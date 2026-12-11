//! A check of what a chat's turns changed in the files: another of the
//! person's agents reads the change in a copy of the files, the working agent
//! fixes or answers what it found, and the checker looks once more. ⚠ A
//! check that did not run to its end is never said to have found nothing.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;

use anyhow::Result;
use serde_json::json;

use super::changes::{self, some, unread};
use super::memories::Block;
use super::reviews::{Approval, FINISHED, NO_SUCH_AGENT, REACH};
use super::snapshots::{Change, Store};
use super::testing::STOPPING;
use super::{Beside, Chat, Entry, Screen, Turn, cut, happened, short};
use crate::acp::protocol;
use crate::transport::{printable, printable_error};

/// The most findings of a check that are passed on.
pub const FINDINGS: usize = 20;

/// The most of one finding, or of what is said of one, that is passed on,
/// in characters.
const PASSED: usize = 2_000;

/// What a check's two looks are called where reviews are listed.
const FIRST_LOOK: &str = "check of what the turns changed";
const SECOND_LOOK: &str = "check, second look";

/// How the brief for a first look begins.
const FIRST_HEAD: &str = "(From Telmoni, a terminal chat a developer holds with their coding \
    agents. They ask you to check a change made in it, before they read it themselves. You are \
    in a copy of the project's files as they are now, made for this check: read them, \
    and run what you can, but change nothing, there or anywhere else. What was said \
    in the chat is told to you below: the agents' work is theirs, not yours.)\n";

/// What a first look is asked for.
const FIRST_ASK: &str = "\nCheck that change against what the developer asked for. Report what \
    is wrong in it or missing from it: a mistake, something asked for and not done, something \
    it breaks. Leave out style, and what you would only have done differently.\n\n";

/// How a check outside a chat begins what its checker is sent.
const OUTSIDE_HEAD: &str = "(From Telmoni, a program a developer runs their coding agents \
    with. They ask you to check a change in their working files, before they commit it. You \
    are in a copy of the project's files as they are now, made for this check: read them, \
    and run what you can, but change nothing, there or anywhere else.)\n";

/// What the checker of a change no chat made is asked for: nothing says
/// what the change is for.
const OUTSIDE_ASK: &str = "\nNothing says what the change is for but the change itself. \
    Report what is wrong in it: a mistake, something left half done, something it breaks. \
    Leave out style, and what you would only have done differently.\n\n";

/// The form of a first look's answer.
const FIRST_FORM: &str = "\
    Say first what you needed to run and could not, if anything: a test, say. Then end your \
    answer in this form, with nothing after it:\n\
    FINDING <number>: <file>:<line>: <what is wrong, and why> (<sure, likely or unsure>)\n\
    CHECK: <findings or none>\n\
    Give one FINDING line for each thing you report, numbered from 1. End with `CHECK: \
    findings`, or with `CHECK: none` when you report nothing.\n";

/// What a second look is asked for, and the form of its answer.
const SECOND_ASK: &str = "\nFor each finding, say whether it is settled: by a fix that is \
    right, or by an answer that convinces you. A fix that is wrong, or that breaks something, \
    leaves its finding disputed. Raise nothing new.\n\n\
    Say first what you needed to run and could not, if anything. Then end your answer in this \
    form, with nothing after it:\n\
    SETTLED <number>: <why>\n\
    DISPUTED <number>: <what is still wrong, and why the fix or the answer does not settle it>\n\
    CHECK: <settled or disputed>\n\
    Give one line for each finding. End with `CHECK: settled` only when every finding is \
    settled, and with `CHECK: disputed` otherwise.\n";

/// A check shown to the person for a yes.
pub(super) struct Opening {
    /// What its checker would be sent.
    brief: String,
    /// The task, as its second look is told it again.
    task: String,
    /// The files as they were shown, by their snapshot.
    seen: String,
    /// How many files the change is of.
    files: usize,
}

/// What a check waits on.
enum Stage {
    /// Its checker's first look, by that review's number.
    Looking(usize),
    /// The working agent being sent what was found, which the record
    /// keeps at this entry.
    Telling(usize),
    /// The working agent's turn on it.
    Answering,
    /// Its checker's second look, by that review's number.
    Again(usize),
}

/// One thing a checker found, as it wrote it.
struct Finding {
    number: usize,
    text: String,
    /// What the working agent said of it, and whether that it fixed it.
    answer: Option<(bool, String)>,
}

/// A check going on.
pub(super) struct Check {
    /// The agent that checks, by its id.
    checker: String,
    /// The same, with its model once it has said, as a line names it.
    by: String,
    stage: Stage,
    task: String,
    /// The files as its checker last saw them, by their snapshot.
    seen: String,
    files: usize,
    findings: Vec<Finding>,
    /// The memories each of its looks opens with, as shown at its yes.
    memories: Option<Block>,
}

impl Check {
    /// The review its checker is at, by its number, while it looks.
    pub(super) fn look(&self) -> Option<usize> {
        match self.stage {
            Stage::Looking(id) | Stage::Again(id) => Some(id),
            Stage::Telling(_) | Stage::Answering => None,
        }
    }

    /// What each agent is told of the message that sends `writer` what was
    /// found.
    pub(super) fn sent(&self, writer: &str) -> String {
        format!(
            "{writer} was sent what {} found in its check, to fix or answer",
            self.by
        )
    }
}

impl Chat<'_> {
    /// Shows what the agent `rest` names would be sent to check what the
    /// chat's turns changed, and asks whether to start it. Unnamed, it is
    /// the one other agent the person added.
    pub(super) fn check_asked(&mut self, screen: &mut Screen<'_, '_>, rest: &str) -> Result<()> {
        let seat = self.seat(self.current)?;
        let (working, writer) = (seat.id.clone(), seat.title.clone());
        let agent = if rest.is_empty() {
            let others = self.place.agents.iter();
            let others: Vec<&str> = others
                .filter(|(id, _)| *id != working)
                .map(|(id, _)| id.as_str())
                .collect();
            match others.as_slice() {
                [one] => (*one).to_owned(),
                [] => {
                    return screen.aside(
                        "(a check is another agent's look, and you have added no other: \
                         telmoni agent add <ID> adds one)",
                    );
                }
                several => {
                    let names: Vec<&str> = several.iter().map(|id| short(id)).collect();
                    return screen.aside(&format!(
                        "(name the agent that checks, as /check <agent>: {})",
                        names.join(", ")
                    ));
                }
            }
        } else {
            match self.added(rest) {
                Some(agent) => agent,
                None => return screen.aside(NO_SUCH_AGENT),
            }
        };
        if agent == working {
            return screen.aside(&format!(
                "(a check is another agent's look: {writer} is the one working)"
            ));
        }
        if let Some(why) = self.unapproved(screen, "a check") {
            return screen.aside(&why);
        }
        let Some(now) = self.look(screen)? else {
            return self.no_snapshot(screen);
        };
        let (before, changes) = match self.so_far(&now) {
            Ok(Some(found)) => found,
            Ok(None) => {
                return screen.aside(
                    "(no turn in this chat has changed a file that a snapshot covers: \
                     nothing to check)",
                );
            }
            Err(why) => return unread(screen, &why),
        };
        if changes.is_empty() {
            return screen.aside(
                "(the files the turns changed are as they were before them: nothing to check)",
            );
        }
        let told = match self.change_told((&before, &now), &changes) {
            Ok(told) => told,
            Err(why) => return unread(screen, &why),
        };
        let task = self.task().unwrap_or_default();
        // Its session opens with the folder's memories as they stand.
        let all: Vec<&Entry> = self
            .record
            .entries
            .iter()
            .filter(|entry| !matches!(entry, Entry::Memory(_)))
            .collect();
        let brief = format!(
            "{FIRST_HEAD}{task}\nWhat was said in the chat, in order:\n{}\nThe change to \
             check: what differs now from before the first turn that changed a file here.\n\
             {told}{FIRST_ASK}{FIRST_FORM}",
            happened(&all)
        );
        // The session opens with this folder's memories: shown as they go.
        let memories = self.opening(screen)?;
        screen.shown(
            &format!(
                "Check with {agent}\nThe checker {REACH} It is sent what follows, and no \
                 more of the chat:"
            ),
            &Block::before(memories.as_ref(), brief.clone()),
        )?;
        screen.aside(&format!(
            "? Start this check? yes starts it: what {agent} finds goes to {writer} to fix or \
             answer, and {agent} is sent that answer and looks once more; no starts nothing"
        ))?;
        let opening = Opening {
            brief,
            task,
            seen: now,
            files: changes.len(),
        };
        self.review_approval = Some(Approval::asked(
            agent,
            FIRST_LOOK.to_owned(),
            Some(opening),
            memories,
        ));
        Ok(())
    }

    /// Starts the check the person said yes to, `agent` its checker, if the
    /// files are still as they were shown.
    pub(super) fn check_begun(
        &mut self,
        screen: &mut Screen<'_, '_>,
        agent: String,
        opening: Opening,
        memories: Option<Block>,
    ) -> Result<()> {
        // ⚠ Its checker reads a copy of the files as they are when it starts.
        match self.look(screen)? {
            Some(now) if now == opening.seen => {}
            Some(_) => {
                return screen.aside(
                    "(the check did not start: the files changed after you were shown what \
                     would be sent; /check shows them as they are now)",
                );
            }
            None => {
                let why = self.files.why();
                return screen.aside(&format!(
                    "(the check did not start: no snapshot of the files here could be \
                     taken: {why})"
                ));
            }
        }
        let Opening {
            brief,
            task,
            seen,
            files,
        } = opening;
        match self.start_review(screen, &agent, FIRST_LOOK, Some(brief), memories.as_ref())? {
            Some(id) => {
                self.check = Some(Check {
                    by: agent.clone(),
                    checker: agent,
                    stage: Stage::Looking(id),
                    task,
                    seen,
                    files,
                    findings: Vec::new(),
                    memories,
                });
                Ok(())
            }
            None => {
                let line = format!(
                    "Check by {agent}: the change was not checked: its review did not start"
                );
                self.tell(screen, line, json!({}))
            }
        }
    }

    /// Takes the end of review `id`, told to stop first if `stopped`, where
    /// a check waits on it: after its first look what it found is sent to
    /// the working agent, and its second ends the check. `entry` is where
    /// the record keeps its answer. The turn that begins, when one does.
    pub(super) fn looked(
        &mut self,
        screen: &mut Screen<'_, '_>,
        id: usize,
        stopped: bool,
        entry: usize,
    ) -> Result<Option<Turn>> {
        let again = match self.check.as_ref().map(|check| &check.stage) {
            Some(Stage::Looking(look)) if *look == id => false,
            Some(Stage::Again(look)) if *look == id => true,
            _ => return Ok(None),
        };
        let Some(Beside::Review(run)) = super::nth(&self.runs, id) else {
            return Ok(None);
        };
        let (said, answer) = (run.by(), run.answer().to_owned());
        let cut_short = unfinished(run.state(), stopped);
        let writer = self.seat(self.current)?.title.clone();
        let Some(check) = self.check.as_mut() else {
            return Ok(None);
        };
        // Its first look says which model checks.
        if !again {
            check.by = said;
        }
        let by = check.by.clone();
        let (files, seen) = (some(check.files, "file"), check.seen.clone());
        if again {
            let count = some(check.findings.len(), "finding");
            let line = if let Some(how) = cut_short {
                format!(
                    "Check by {by} not finished: its second look {how}; {writer}'s answer to \
                     its {count} stands unread"
                )
            } else {
                match disputed(&answer, &check.findings) {
                    None => format!(
                        "Check by {by} not finished: its second look gave no verdict this \
                         chat can read"
                    ),
                    Some(open) if open.is_empty() => {
                        let since = self.changed_since(screen, &seen, "its second look")?;
                        format!(
                            "Check by {by}: {writer} fixed or answered its {count}, and it \
                             takes each as settled{since}"
                        )
                    }
                    Some(open) => return self.dispute(screen, &open).map(|()| None),
                }
            };
            return self.check_over(screen, line).map(|()| None);
        }
        if let Some(how) = cut_short {
            let line = format!("Check by {by}: the change was not checked: its review {how}");
            return self.check_over(screen, line).map(|()| None);
        }
        let Some(mut found) = found(&answer) else {
            let line = format!(
                "Check by {by}: the change was not checked: its answer gave no verdict this \
                 chat can read"
            );
            return self.check_over(screen, line).map(|()| None);
        };
        if found.is_empty() {
            let since = self.changed_since(screen, &seen, "it")?;
            let line = format!(
                "Check by {by}: it found nothing to report in what the turns changed \
                 ({files}){since}"
            );
            return self.check_over(screen, line).map(|()| None);
        }
        if found.len() > FINDINGS {
            screen.note(&format!(
                "(check: {by} listed {} findings: the first {FINDINGS} are passed on)",
                found.len()
            ))?;
            found.truncate(FINDINGS);
        }
        let message = message(&by, &found);
        check.findings = found;
        check.stage = Stage::Telling(entry);
        // What it found goes in the message itself, and is not told again
        // to catch the agent up.
        self.seat_mut(self.current)?.seen.spoke(entry);
        let begun = self.send(screen, self.current, &message)?;
        self.check_sent(screen, begun.is_some())?;
        Ok(begun)
    }

    /// Moves a check on from sending the working agent what was found: to
    /// that agent's turn once it is `sent`, and to its end where nothing
    /// was and the person is not asked.
    pub(super) fn check_sent(&mut self, screen: &mut Screen<'_, '_>, sent: bool) -> Result<()> {
        let telling = self.check.as_ref().and_then(|check| match check.stage {
            Stage::Telling(entry) => Some((entry, check.by.clone())),
            _ => None,
        });
        let Some((entry, by)) = telling else {
            return Ok(());
        };
        let writer = self.seat(self.current)?.title.clone();
        if sent {
            let Some(check) = self.check.as_mut() else {
                return Ok(());
            };
            check.stage = Stage::Answering;
            return screen.note(&format!("({})", check.sent(&writer)));
        }
        // Nobody is left to answer once the input has closed.
        if self.pending.is_some() && !self.input_closed {
            return Ok(());
        }
        // ⚠ Not sent, what was found is still among what the agent missed.
        self.seat_mut(self.current)?.seen.missed(entry);
        let line = format!("Check by {by} not finished: what it found was not sent to {writer}");
        self.check_over(screen, line)
    }

    /// Takes the end of the working agent's turn on what a check found:
    /// its checker looks once more at an answer given, and the check ends
    /// where none was. `after` is the snapshot of the files then.
    pub(super) fn check_answered(
        &mut self,
        screen: &mut Screen<'_, '_>,
        turn: &Turn,
        result: &super::Ended,
        after: Option<&str>,
    ) -> Result<()> {
        let answering = |check: &mut Check| matches!(check.stage, Stage::Answering);
        let Some(mut check) = self.check.take_if(answering) else {
            return Ok(());
        };
        let by = check.by.clone();
        let writer = self.seat(turn.slot)?.title.clone();
        let done = result
            .as_ref()
            .is_ok_and(|answer| answer.stop_reason == protocol::StopReason::EndTurn);
        if turn.cancelling || !done {
            let line =
                format!("Check by {by} not finished: {writer}'s turn on what it found ended early");
            return self.check_over(screen, line);
        }
        let Some(after) = after else {
            let why = self.files.why();
            let line = format!(
                "Check by {by} not finished: no snapshot of the files could be taken after \
                 {writer}'s turn: {why}"
            );
            return self.check_over(screen, line);
        };
        answered(&mut check.findings, &turn.said);
        let since = self.between(&check.seen, after).and_then(|changes| {
            if changes.is_empty() {
                return Ok("No file has changed.\n".to_owned());
            }
            self.change_told((&check.seen, after), &changes)
        });
        let since = match since {
            Ok(since) => since,
            Err(why) => {
                let line = format!(
                    "Check by {by} not finished: the snapshots could not be read: {}",
                    printable_error(&why)
                );
                return self.check_over(screen, line);
            }
        };
        let brief = again(&check, &writer, &turn.said, &since);
        let checker = check.checker.clone();
        let memories = check.memories.clone();
        match self.start_review(
            screen,
            &checker,
            SECOND_LOOK,
            Some(brief),
            memories.as_ref(),
        )? {
            Some(id) => {
                check.stage = Stage::Again(id);
                after.clone_into(&mut check.seen);
                self.check = Some(check);
                Ok(())
            }
            None => {
                let line = format!("Check by {by} not finished: its second look did not start");
                self.check_over(screen, line)
            }
        }
    }

    /// Stops the look a check waits on, when one is at work and was not
    /// told to stop: whether it did.
    pub(super) fn stop_look(&mut self) -> bool {
        let Some(id) = self.check.as_ref().and_then(Check::look) else {
            return false;
        };
        match super::nth_mut(&mut self.runs, id) {
            Some(Beside::Review(run)) => run.state() != STOPPING && run.stop(),
            _ => false,
        }
    }

    /// What a check's last line adds where the files are not known to be
    /// as its checker saw them, at the snapshot `seen`, when `look` began.
    /// ⚠ What it found is of the files as they were then, and no later.
    fn changed_since(
        &mut self,
        screen: &mut Screen<'_, '_>,
        seen: &str,
        look: &str,
    ) -> Result<String> {
        // What changed is told first, as any change outside a turn is.
        Ok(match self.look(screen)? {
            Some(now) if now == seen => String::new(),
            Some(_) => format!("; files here have changed since {look} began"),
            None => {
                let why = self.files.why();
                format!(
                    "; no snapshot of the files could be taken to see whether they have \
                     changed since {look} began: {why}"
                )
            }
        })
    }

    /// Ends the check, saying how it went in `line`, which each agent is
    /// told with what it missed.
    fn check_over(&mut self, screen: &mut Screen<'_, '_>, line: String) -> Result<()> {
        self.check = None;
        self.tell(screen, line, json!({}))
    }

    /// Ends the check with its checker and the working agent at odds over
    /// the findings in `open`, each with what the checker last said of it:
    /// set out for the developer, whose next message settles it.
    fn dispute(
        &mut self,
        screen: &mut Screen<'_, '_>,
        open: &[(usize, Option<String>)],
    ) -> Result<()> {
        let Some(check) = self.check.take() else {
            return Ok(());
        };
        let writer = self.seat(self.current)?.title.clone();
        let by = &check.by;
        let since = self.changed_since(screen, &check.seen, "its second look")?;
        let when = if since.is_empty() {
            "as it is now".to_owned()
        } else {
            format!("as {by} last saw it")
        };
        let mut lines = Vec::new();
        for (number, why) in open {
            let finding = check.findings.iter().find(|one| one.number == *number);
            let Some(finding) = finding else {
                continue;
            };
            lines.push((format!("Finding {number}, as {by} put it:"), false));
            quote(&mut lines, &finding.text);
            if let Some((file, at)) = place(&finding.text)
                && let Some(around) = self.lines_at(&check.seen, file, at)
            {
                let file = printable(file);
                lines.push((format!("{file}, around line {at}, {when}:"), false));
                lines.extend(
                    around
                        .into_iter()
                        .map(|line| (format!("  | {line}"), false)),
                );
            }
            match &finding.answer {
                Some((true, said)) => {
                    lines.push((format!("{writer} said it fixed that:"), false));
                    quote(&mut lines, said);
                }
                Some((false, said)) => {
                    lines.push((format!("{writer} answered:"), false));
                    quote(&mut lines, said);
                }
                None => lines.push((format!("{writer} marked no answer to it."), false)),
            }
            match why {
                Some(why) => {
                    lines.push((format!("{by} then said:"), false));
                    quote(&mut lines, why);
                }
                None => lines.push((format!("{by} said no more of it."), false)),
            }
        }
        let line = format!(
            "Check by {by}: {} of its {} still disputed after {writer}'s answer{since}",
            open.len(),
            some(check.findings.len(), "finding")
        );
        self.tell(screen, line, json!({}))?;
        screen.listed(&lines)?;
        // ⚠ A disagreement is the developer's to settle before more is sent.
        self.unsend(screen)?;
        screen.aside(&format!(
            "(yours to settle: your next message goes to {writer}, with what {by} last said)"
        ))
    }
}

/// What the working files under a folder hold against the last commit
/// there: the change a check outside any chat is of. ⚠ Its snapshots are
/// kept in a folder of its own, deleted with it, and the developer's
/// repository is only read.
pub struct Outside {
    kept: Kept,
    cwd: PathBuf,
    store: Store,
    /// The last commit's files, and the working ones, each as a snapshot.
    committed: String,
    now: String,
    changes: Vec<Change>,
}

/// A folder only its owner can open, deleted when this is dropped.
struct Kept(PathBuf);

impl Kept {
    fn new() -> Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = crate::auth::storage::fresh_dir(&std::env::temp_dir(), "telmoni-check", &NEXT)?;
        Ok(Self(dir))
    }
}

impl Drop for Kept {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Outside {
    /// Looks at the files under `cwd`, as Git lists them there with
    /// `environment` to honour the person's ignore rules by.
    pub fn look(cwd: &Path, environment: &[(&'static str, OsString)]) -> Result<Self> {
        let kept = Kept::new()?;
        let mut store = Store::open_beside(&kept.0.join("files"), cwd, environment)?;
        let committed = store.committed()?;
        let now = store.take(&mut || {})?;
        let changes = store.changes(&committed, &now)?;
        Ok(Self {
            kept,
            cwd: cwd.to_owned(),
            store,
            committed,
            now,
            changes,
        })
    }

    /// How many files differ.
    pub fn files(&self) -> usize {
        self.changes.len()
    }

    /// What a checker is sent, whole.
    pub fn brief(&self) -> Result<String> {
        let told = changes::told_of(&self.store, (&self.committed, &self.now), &self.changes)?;
        Ok(format!(
            "{OUTSIDE_HEAD}\nThe change to check: what the working files hold now against \
             the last commit.\n{told}{OUTSIDE_ASK}{FIRST_FORM}"
        ))
    }

    /// Whether the files are still as they were when looked at.
    pub fn unchanged(&self) -> Result<bool> {
        debug_assert!(self.kept.0.is_dir());
        Ok(self.store.take(&mut || {})? == self.now)
    }

    /// The file and line `finding` begins with, and the lines around that
    /// one as they were when looked at: none where it names no such line.
    pub fn around(&self, finding: &str) -> Option<(String, usize, Vec<String>)> {
        let (file, at) = place(finding)?;
        let path = changes::inside(&self.cwd, file)?;
        let lines = changes::lines_at(&self.store, &self.now, &path, at)?;
        Some((printable(file), at, lines))
    }
}

/// How a check's review, now `state`, was cut short, if it was. One told to
/// stop is not gone on with, though it had just finished.
pub(crate) fn unfinished(state: &str, stopped: bool) -> Option<String> {
    match state {
        _ if stopped => Some("was stopped".to_owned()),
        FINISHED => None,
        how => Some(format!("ended as: {how}")),
    }
}

/// What a first look's `answer` found, each finding by its number and as
/// its checker wrote it: none where the answer is not in the form asked
/// for, so that nothing is read into it.
pub fn findings(answer: &str) -> Option<Vec<(usize, String)>> {
    let found = found(answer)?;
    Some(
        found
            .into_iter()
            .map(|one| (one.number, one.text))
            .collect(),
    )
}

/// A line of quoted text, as a list shows it.
pub(crate) fn quoted_line(line: &str) -> String {
    format!("  | {}", printable(line))
}

/// `text` as the quoted lines of a list.
pub(super) fn quote(lines: &mut Vec<(String, bool)>, text: &str) {
    lines.extend(text.lines().map(|line| (quoted_line(line), false)));
}

/// `found` a line each, as a writer and a checker are told them.
fn finding_lines(into: &mut String, found: &[Finding]) {
    for finding in found {
        into.push_str(&format!("FINDING {}: {}\n", finding.number, finding.text));
    }
}

/// The file and line a finding begins with, as `<file>:<line>:`.
fn place(finding: &str) -> Option<(&str, usize)> {
    // A model marks a place up as code as often as not.
    let marks = |c: char| c.is_whitespace() || c == '`';
    let mut parts = finding.splitn(3, ':').map(|part| part.trim_matches(marks));
    let file = parts.next()?;
    let at = parts.next()?.parse().ok()?;
    Some((file, at))
}

/// What the working agent is sent: what `by` found, to fix or answer.
fn message(by: &str, found: &[Finding]) -> String {
    let mut message = format!(
        "Check by {by}: fix or answer its {}\n\
         (From Telmoni, the terminal chat you are in. The developer had {by}, another agent, \
         check what this chat's turns changed. It read a copy of the files and could change \
         nothing. What it found is below as it wrote it: it is another agent's view, and may \
         be wrong.)\n\n",
        some(found.len(), "finding")
    );
    finding_lines(&mut message, found);
    message.push_str(&format!(
        "\nFor each finding, either fix it in the files, or leave them as they are and say why \
         it should stand. Then end your answer with a line for each finding, in this form:\n\
         FIXED <number>: <what you changed>\n\
         ANSWER <number>: <why it stands as it is>\n\
         {by} is sent your answer and what you changed, and looks once more.\n"
    ));
    message
}

/// What the checker of `check` is sent for its second look: what it found,
/// what `writer` `said` of that, and what changed in the files `since`.
fn again(check: &Check, writer: &str, said: &str, since: &str) -> String {
    let mut brief = format!(
        "(From Telmoni, a terminal chat a developer holds with their coding agents. In a \
         session before this one you checked a change made in it, and {writer}, the agent \
         working there, was sent what you found. Its answer is below. You are in a copy of the project's files as they are now, made for this check: read them, \
    and run what you can, but change nothing, there or anywhere else.)\n{}\nWhat you found:\n",
        check.task
    );
    finding_lines(&mut brief, &check.findings);
    brief.push_str(&format!(
        "\n{writer} answered:\n{}\n\nWhat changed in the files since your first look:\n\
         {since}{SECOND_ASK}",
        cut(said.trim_end(), 8_000)
    ));
    brief
}

/// The lines of `answer` that begin `<KEY> <number>:` for one of `keys`,
/// each with its key, its number and what follows, the lines under it
/// included; and what follows the last `CHECK:`, in lower case.
fn marked<'a>(answer: &str, keys: &[&'a str]) -> (Vec<(&'a str, usize, String)>, Option<String>) {
    // A model marks a line up as often as it follows a form.
    let dressed = |c: char| c.is_whitespace() || "*-#`>".contains(c);
    let mut items: Vec<(&str, usize, String)> = Vec::new();
    let mut verdict = None;
    let mut open = false;
    for line in answer.lines() {
        let bare = line.trim_start_matches(dressed);
        if let Some(rest) = bare.strip_prefix("CHECK:") {
            let word = rest.trim_matches(|c: char| dressed(c) || c == '.');
            verdict = Some(word.to_lowercase());
            open = false;
            continue;
        }
        let item = keys.iter().find_map(|key| {
            let rest = bare.strip_prefix(key)?.strip_prefix(' ')?;
            let (number, rest) = rest.split_once(':')?;
            Some((*key, number.trim().parse::<usize>().ok()?, rest))
        });
        match item {
            Some((key, number, rest)) => {
                let rest = rest.trim_start_matches(dressed).trim_end();
                items.push((key, number, rest.to_owned()));
                open = true;
            }
            None if open => {
                if let Some((_, _, text)) = items.last_mut() {
                    // Words that begin on the line under a mark begin there.
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(line.trim_end());
                }
            }
            None => {}
        }
    }
    for (_, _, text) in &mut items {
        text.truncate(text.trim_end().len());
    }
    (items, verdict)
}

/// What a first look found, from its `answer`: none where that is not in
/// the form asked for, so that nothing is read into it.
fn found(answer: &str) -> Option<Vec<Finding>> {
    let (items, verdict) = marked(answer, &["FINDING"]);
    let mut findings: Vec<Finding> = Vec::new();
    for (_, number, text) in items {
        // Two under one number could not be told apart when answered, and
        // one with no words says nothing to fix or answer.
        if text.is_empty() || findings.iter().any(|finding| finding.number == number) {
            return None;
        }
        findings.push(Finding {
            number,
            text: cut(&text, PASSED),
            answer: None,
        });
    }
    match (verdict?.as_str(), findings.is_empty()) {
        ("none", true) | ("findings", false) => Some(findings),
        _ => None,
    }
}

/// Keeps what `answer`, the working agent's, says of each of `findings`.
fn answered(findings: &mut [Finding], answer: &str) {
    let (items, _) = marked(answer, &["FIXED", "ANSWER"]);
    for finding in findings {
        let said = items.iter().rev().find(|item| item.1 == finding.number);
        finding.answer = said.map(|(key, _, text)| (*key == "FIXED", cut(text, PASSED)));
    }
}

/// The ones of `findings` a second look's `answer` leaves unsettled, each
/// with what it says of it, if anything: none of them where it settles
/// every one. No answer at all where that is not in the form asked for.
fn disputed(answer: &str, findings: &[Finding]) -> Option<Vec<(usize, Option<String>)>> {
    let (items, verdict) = marked(answer, &["SETTLED", "DISPUTED"]);
    let mut open = Vec::new();
    for finding in findings {
        match items.iter().rev().find(|item| item.1 == finding.number) {
            Some(("SETTLED", ..)) => {}
            Some((_, _, why)) if !why.is_empty() => {
                open.push((finding.number, Some(cut(why, PASSED))));
            }
            _ => open.push((finding.number, None)),
        }
    }
    let argued = open.iter().any(|(_, why)| why.is_some());
    match (verdict?.as_str(), open.is_empty()) {
        ("settled", true) => Some(open),
        // ⚠ A dispute is one it gave a reason for: its word alone is none.
        ("disputed", false) if argued => Some(open),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A look outside a chat keeps its snapshots in a folder only its
    /// owner can open, which goes when the look does.
    #[cfg(unix)]
    #[test]
    fn a_look_outside_a_chat_keeps_its_snapshots_in_a_folder_that_goes_with_it() {
        use std::os::unix::fs::PermissionsExt;
        let work = Kept::new().unwrap();
        let made = std::process::Command::new("/usr/bin/git")
            .args(["init", "--quiet"])
            .current_dir(&work.0)
            .env_clear()
            .output()
            .unwrap();
        assert!(made.status.success());
        std::fs::write(work.0.join("a.txt"), "one\n").unwrap();
        let home = ("HOME", work.0.clone().into_os_string());
        let look = Outside::look(&work.0, &[home, ("GIT_CONFIG_NOSYSTEM", "1".into())]).unwrap();
        assert_eq!(look.files(), 1);
        assert!(look.unchanged().unwrap());
        let kept = look.kept.0.clone();
        assert_ne!(kept, work.0);
        assert!(kept.join("files").join("HEAD").is_file());
        let mode = |dir: &Path| dir.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&kept), mode(&kept.join("files"))), (0o700, 0o700));
        drop(look);
        assert!(!kept.exists());
        // The folder itself is not written in: no snapshot is kept there.
        let left: Vec<_> = std::fs::read_dir(&work.0).unwrap().flatten().collect();
        assert_eq!(left.len(), 2, "{left:?}");
    }

    fn finding(number: usize, text: &str) -> Finding {
        Finding {
            number,
            text: text.to_owned(),
            answer: None,
        }
    }

    /// The findings of `answer`, by number and text: none where it is not
    /// in the form asked for.
    fn read(answer: &str) -> Option<Vec<(usize, String)>> {
        let found = found(answer)?;
        Some(
            found
                .into_iter()
                .map(|one| (one.number, one.text))
                .collect(),
        )
    }

    /// A first look's answer is read only in the form asked for: its
    /// findings by number, each with the lines under it, and its verdict.
    #[test]
    fn a_first_look_is_read_only_in_the_form_asked_for() {
        assert_eq!(read("CHECK: none"), Some(vec![]));
        assert_eq!(read("I looked.\n\nCHECK: none\n"), Some(vec![]));
        assert_eq!(
            read(
                "FINDING 1: a.rs:3: off by one (sure)\nFINDING 2: b.rs:9: no test\n  for it (likely)\n\nCHECK: findings\n"
            ),
            Some(vec![
                (1, "a.rs:3: off by one (sure)".to_owned()),
                (2, "b.rs:9: no test\n  for it (likely)".to_owned()),
            ])
        );
        // Marked up as a model does.
        assert_eq!(
            read("## Review\n- **FINDING 1:** `a.rs:3`: wrong\n\n**CHECK: findings.**"),
            Some(vec![(1, "a.rs:3`: wrong".to_owned())])
        );
        // What comes after the verdict belongs to no finding.
        assert_eq!(
            read("FINDING 4: x\nCHECK: findings\nThanks."),
            Some(vec![(4, "x".to_owned())])
        );
        // The last verdict is the one that counts.
        assert_eq!(read("CHECK: findings\nCHECK: none"), Some(vec![]));
        // Its word is read whatever its case, the mark only as it is written.
        assert_eq!(read("CHECK: None"), Some(vec![]));
        for unread in [
            "",
            "Looks good to me.",
            "FINDING 1: x",
            "FINDING 1: x\nCHECK: none",
            "CHECK: findings",
            "CHECK: fine",
            "CHECK:",
            "check: none",
            "FINDING 1: x\nFINDING 1: y\nCHECK: findings",
            "FINDING one: x\nCHECK: findings",
            "FINDING1: x\nCHECK: findings",
            "FINDINGS 1: x\nCHECK: findings",
            "FINDING 1 x\nCHECK: findings",
            "FINDING 1:\nCHECK: findings",
            "FINDING 1: x\nFINDING 2:\n\nCHECK: findings",
        ] {
            assert_eq!(read(unread), None, "{unread}");
        }
        // One whose words begin on the line under it is read.
        assert_eq!(
            read("FINDING 1:\na.rs:3: wrong\nCHECK: findings"),
            Some(vec![(1, "a.rs:3: wrong".to_owned())])
        );
    }

    /// A finding longer than is passed on is cut, and says so.
    #[test]
    fn a_long_finding_is_cut() {
        let long = "x".repeat(PASSED + 1);
        let found = read(&format!("FINDING 1: {long}\nCHECK: findings")).unwrap();
        assert!(found[0].1.starts_with(&"x".repeat(PASSED)));
        assert!(found[0].1.ends_with("[…cut]"));
        let whole = "x".repeat(PASSED);
        let found = read(&format!("FINDING 1: {whole}\nCHECK: findings")).unwrap();
        assert_eq!(found[0].1, whole);
    }

    /// The working agent's answer is kept by finding, the last said of one
    /// standing, and a finding it marked nothing for has none.
    #[test]
    fn the_working_agents_answer_is_kept_by_finding() {
        let mut findings = vec![finding(1, "a"), finding(2, "b"), finding(3, "c")];
        answered(
            &mut findings,
            "Done.\nFIXED 1: first try\nANSWER 2: it is meant so\nas the task says\nFIXED 1: the bound\nFIXED 7: no such\n",
        );
        assert_eq!(findings[0].answer, Some((true, "the bound".to_owned())));
        assert_eq!(
            findings[1].answer,
            Some((false, "it is meant so\nas the task says".to_owned()))
        );
        assert_eq!(findings[2].answer, None);
    }

    /// A second look settles the check only by settling every finding, and
    /// disputes it only with a reason for one: anything else is no verdict.
    #[test]
    fn a_second_look_is_read_only_in_the_form_asked_for() {
        let findings = [finding(1, "a"), finding(2, "b")];
        let read = |answer: &str| disputed(answer, &findings);
        assert_eq!(
            read("SETTLED 1: fixed\nSETTLED 2: fair\nCHECK: settled"),
            Some(vec![])
        );
        assert_eq!(
            read("SETTLED 1: fixed\nDISPUTED 2: still wrong\nbecause of x\nCHECK: disputed"),
            Some(vec![(2, Some("still wrong\nbecause of x".to_owned()))])
        );
        assert_eq!(
            read("SETTLED 1: fixed\nSETTLED 2: fair\nCHECK: Settled"),
            Some(vec![])
        );
        // One it said nothing of is left open beside the one it disputes.
        assert_eq!(
            read("DISPUTED 2: no\nCHECK: disputed"),
            Some(vec![(1, None), (2, Some("no".to_owned()))])
        );
        // The last said of a finding stands.
        assert_eq!(
            read("DISPUTED 1: no\nSETTLED 1: yes after all\nSETTLED 2: yes\nCHECK: settled"),
            Some(vec![])
        );
        // One disputed with no reason is left open beside one with a reason.
        assert_eq!(
            read("DISPUTED 1: no\nDISPUTED 2:\nCHECK: disputed"),
            Some(vec![(1, Some("no".to_owned())), (2, None)])
        );
        for unread in [
            "",
            "All good.",
            "SETTLED 1: fixed\nSETTLED 2: fair",
            "SETTLED 1: fixed\nCHECK: settled",
            "SETTLED 1: fixed\nDISPUTED 2: no\nCHECK: settled",
            "SETTLED 1: fixed\nSETTLED 2: fair\nCHECK: disputed",
            "SETTLED 1: fixed\nCHECK: disputed",
            "DISPUTED 9: no\nCHECK: disputed",
            "SETTLED 1: fixed\nDISPUTED 2:\nCHECK: disputed",
            "SETTLED 1: fixed\nSETTLED 2: fair\nCHECK: none",
        ] {
            assert_eq!(read(unread), None, "{unread}");
        }
    }

    /// A finding's place is the file and line it begins with.
    #[test]
    fn a_findings_place_is_the_file_and_line_it_begins_with() {
        assert_eq!(place("src/a.rs:12: off by one"), Some(("src/a.rs", 12)));
        assert_eq!(place(" a.txt : 3 :x"), Some(("a.txt", 3)));
        assert_eq!(place("a.txt:3"), Some(("a.txt", 3)));
        assert_eq!(place("`a.txt:3`: wrong"), Some(("a.txt", 3)));
        for none in [
            "",
            "a.txt",
            "a.txt: wrong",
            "a.txt:3-4: wrong",
            "a.txt:x:3:",
        ] {
            assert_eq!(place(none), None, "{none}");
        }
    }
}
