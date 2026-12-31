//! A tool call as far as its agent has told of it, whichever version of the
//! protocol that speaks. Its session keeps each and hands out the whole of it:
//! nothing that shows one, records it or asks about it puts it together again.

use std::borrow::Cow;
use std::sync::Arc;

use serde_json::Value;

use super::message::{each, text};

/// What kind of thing a call does, as its agent hints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
    /// None that is told, or one that this program does not know.
    #[default]
    Other,
}

impl Kind {
    fn read(said: &str) -> Self {
        match said {
            "read" => Self::Read,
            "edit" => Self::Edit,
            "delete" => Self::Delete,
            "move" => Self::Move,
            "search" => Self::Search,
            "execute" => Self::Execute,
            "think" => Self::Think,
            "fetch" => Self::Fetch,
            "switch_mode" => Self::SwitchMode,
            _ => Self::Other,
        }
    }
}

/// How far a call has come.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    /// Yet to run: its input is still being written, or it waits for a yes.
    #[default]
    Pending,
    /// ⚠ So is a call in a state this program does not know: it is never
    /// taken to be over by a word nobody here can read.
    InProgress,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl Status {
    fn read(said: &str) -> Self {
        match said {
            "pending" => Self::Pending,
            "paused" => Self::Paused,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => Self::InProgress,
        }
    }

    #[must_use]
    pub fn is_over(self) -> bool {
        self == Self::Completed || self.is_undone()
    }

    /// Whether it is over without having done what it was to do.
    #[must_use]
    pub fn is_undone(self) -> bool {
        matches!(self, Self::Failed | Self::Cancelled)
    }

    /// The protocol's word for it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Paused => "paused",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A place in a file that a call is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub path: String,
    pub line: Option<u64>,
}

/// A piece of a message, or of what a tool call shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Text(String),
    /// What is no text, an image say: only its kind, and its address where it
    /// has one, are passed on.
    Other {
        kind: String,
        uri: Option<String>,
    },
}

impl Block {
    /// None where `block` holds nothing that can be told of.
    pub(crate) fn read(block: &Value) -> Option<Self> {
        match (text(block, "text"), text(block, "type")) {
            (Some(text), _) => Some(Self::Text(text.to_owned())),
            (None, None | Some("text")) => None,
            (None, Some(kind)) => Some(Self::Other {
                kind: kind.to_owned(),
                uri: text(block.get("resource").unwrap_or(block), "uri").map(str::to_owned),
            }),
        }
    }
}

/// What a v2 agent says is done with a file, beside the text of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    Add,
    Modify,
    Delete,
    Move,
    Copy,
    /// One this program does not know, in its agent's word.
    Other(String),
}

/// A change to a file, as an agent tells of it. ⚠ That is no proof that the
/// file on the disk is so.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileChange {
    /// None where the agent named no file.
    pub path: Option<String>,
    pub old_path: Option<String>,
    pub operation: Option<Operation>,
    /// None where the file is new, or its text was not given.
    pub old_text: Option<String>,
    pub new_text: Option<String>,
}

impl FileChange {
    /// The one `said` tells of, in v1's fields and what v2 has beside them.
    pub(crate) fn read(said: &Value) -> Self {
        let of = |key| text(said, key).map(str::to_owned);
        Self {
            path: of("path"),
            old_path: of("oldPath"),
            operation: of("operation").map(|operation| match operation.as_str() {
                "add" => Operation::Add,
                "modify" => Operation::Modify,
                "delete" => Operation::Delete,
                "move" => Operation::Move,
                "copy" => Operation::Copy,
                _ => Operation::Other(operation),
            }),
            old_text: of("oldText"),
            new_text: of("newText"),
        }
    }
}

/// One of the things a call shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Block(Block),
    Change(FileChange),
    /// What this terminal prints: that is in [`Call::output`].
    Terminal(String),
    /// Of a kind this program does not know, or that its agent did not name.
    Other(String),
}

/// How what has no kind is told of.
const UNNAMED: &str = "of no kind it named";

impl Part {
    /// The one `part` is, in v1's shape; none where it holds nothing.
    pub(crate) fn read(part: &Value) -> Option<Self> {
        let of = |kind: Option<&str>| Self::Other(kind.unwrap_or(UNNAMED).to_owned());
        Some(match text(part, "type") {
            Some("content") => {
                let block = part.get("content").unwrap_or(&Value::Null);
                match Block::read(block) {
                    Some(block) => Self::Block(block),
                    None if text(block, "type") == Some("text") => return None,
                    None => of(None),
                }
            }
            Some("diff") => Self::Change(FileChange::read(part)),
            Some("terminal") => {
                Self::Terminal(text(part, "terminalId").unwrap_or_default().to_owned())
            }
            kind => of(kind),
        })
    }

    pub(crate) fn text(&self) -> Option<&str> {
        match self {
            Self::Block(Block::Text(text)) => Some(text),
            _ => None,
        }
    }
}

/// The most of what a call prints that is kept, in bytes: it may go on for
/// hours.
const KEPT: usize = 1 << 20;

/// What a call, or a terminal, prints as it comes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Printed {
    text: String,
    /// The lines past what is kept: how many have ended, and whether another
    /// has begun.
    past: usize,
    open: bool,
    /// Whether it is what terminals printed: nothing takes the place of that.
    terminals: bool,
    /// Whether more of it can be on its way.
    running: bool,
}

impl Printed {
    /// What `terminals` printed, one after another, and whether that is
    /// `running` on; none where they printed nothing.
    pub(crate) fn by<'p>(terminals: impl Iterator<Item = &'p Self>, running: bool) -> Option<Self> {
        let mut all = Self {
            terminals: true,
            running,
            ..Self::default()
        };
        for one in terminals {
            all.add(&one.text);
            all.past += one.past;
            all.open |= one.open;
        }
        let printed = !all.text.is_empty() || all.past > 0 || all.open;
        printed.then_some(all)
    }

    pub(crate) fn add(&mut self, piece: &str) {
        let full = self.past > 0 || self.open;
        let room = if full {
            0
        } else {
            KEPT.saturating_sub(self.text.len())
        };
        let (kept, past) = piece.split_at(piece.floor_char_boundary(room));
        self.text.push_str(kept);
        if !past.is_empty() {
            self.past += past.matches('\n').count();
            self.open = !past.ends_with('\n');
        }
    }
}

/// What a call printed, as far as its agent has told.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output<'a> {
    pub text: Cow<'a, str>,
    /// How many lines came after `text`, which is as much as is kept.
    pub more: usize,
    /// Whether more can be on its way.
    pub running: bool,
}

/// A tool call, each thing as its agent last gave it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Call {
    /// The id its agent gave it. ⚠ Another agent's call, or another
    /// session's, can have the same. Empty in a request for a permission that
    /// is about no call.
    pub id: String,
    pub title: String,
    /// The tool it is a call of, where that is told beside the title.
    pub tool: String,
    pub kind: Kind,
    pub status: Status,
    pub locations: Vec<Location>,
    pub content: Vec<Part>,
    /// What it was called with. The protocol leaves this to the agent: it
    /// alone is as it came.
    pub input: Option<Value>,
    /// What it returned, where that is text.
    returned: Option<String>,
    printed: Option<Printed>,
    /// The changes to files it last gave, where what it shows now has none.
    given: Vec<FileChange>,
    /// Those of its changes that were said only as it asked to make them.
    asked: Vec<FileChange>,
    /// Those that were not allowed, and were not said or asked for since.
    refused: Vec<FileChange>,
    /// What it was as it was allowed, by its title, kind and input alone. None
    /// where the last answer about it was a no, or it has none.
    allowed: Option<Arc<Self>>,
    marks: Marks,
}

/// How what a call holds was come by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Marks {
    /// Whether it has been said to run, or to be over.
    begun: bool,
    /// Whether its agent has asked for it to be allowed.
    asked_for: bool,
    /// Which of the two tells what it printed.
    printed_in: PrintedIn,
    /// Whether it is cancelled by this program's word, not by its agent's.
    given_up: bool,
}

/// Where the last word on what a call printed is. ⚠ What it shows before it
/// runs says what it is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum PrintedIn {
    #[default]
    Nothing,
    Content,
    Returned,
    /// Said at once in both.
    Either,
}

/// What one message of an agent says of a call: what it leaves out is none.
#[derive(Clone, Debug, Default)]
pub(crate) struct Said {
    pub(crate) title: Option<String>,
    pub(crate) tool: Option<String>,
    pub(crate) kind: Option<Kind>,
    pub(crate) status: Option<Status>,
    pub(crate) locations: Option<Vec<Location>>,
    pub(crate) content: Option<Vec<Part>>,
    /// What it shows beside what it did.
    pub(crate) more: Vec<Part>,
    pub(crate) input: Option<Option<Value>>,
    pub(crate) returned: Option<Option<String>>,
    /// The next piece of what it prints.
    pub(crate) piece: Option<String>,
    /// Whether something in the list of where it is, and in that of what it
    /// shows, is not as the protocol has it. ⚠ What is left of such a list
    /// takes the place of nothing that stands.
    pub(crate) partly_placed: bool,
    pub(crate) partly_shown: bool,
}

impl Said {
    /// Reads `said`, whose content `parts` takes apart, each of it being
    /// `whole` or not. With `takes_back`, what is null is again as a call
    /// begins, as in v2; without, it was not said, as in v1. ⚠ Nor is what
    /// has another type than the protocol's.
    pub(crate) fn read(
        said: &Value,
        takes_back: bool,
        parts: impl Fn(&Value) -> Vec<Part>,
        whole: impl Fn(&Value) -> bool,
    ) -> Self {
        fn field<T: Default>(
            value: Option<&Value>,
            read: impl Fn(&Value) -> Option<T>,
        ) -> Option<T> {
            match value? {
                Value::Null => Some(T::default()),
                value => read(value),
            }
        }
        let of = |key| {
            let value = said.get(key);
            value.filter(|value| takes_back || !value.is_null())
        };
        let words = |value: &Value| value.as_str().map(str::to_owned);
        let partly = |key, whole: &dyn Fn(&Value) -> bool| {
            let all = of(key).and_then(Value::as_array);
            all.is_some_and(|all| !all.iter().all(whole))
        };
        Self {
            title: field(of("title"), words),
            tool: field(of("name"), words),
            kind: field(of("kind"), |kind| Some(Kind::read(kind.as_str()?))),
            status: field(of("status"), |status| Some(Status::read(status.as_str()?))),
            locations: field(of("locations"), |all| {
                each(all, |at| {
                    Some(Location {
                        path: text(at, "path")?.to_owned(),
                        line: at.get("line").and_then(Value::as_u64),
                    })
                })
            }),
            content: field(of("content"), |all| {
                // ⚠ A list in which nothing names its kind is no word of
                // what the call shows: it takes the place of nothing.
                let named = all.as_array()?.iter().any(names_a_kind);
                each(all, |part| if named { parts(part) } else { Vec::new() })
            }),
            more: Vec::new(),
            input: field(of("rawInput"), |input| Some(Some(input.clone()))),
            returned: field(of("rawOutput"), |output| {
                let text = output.as_str().or_else(|| text(output, "output"));
                Some(text.map(str::to_owned))
            }),
            piece: piece(said).map(str::to_owned),
            partly_placed: partly("locations", &|at| text(at, "path").is_some()),
            partly_shown: partly("content", &whole),
        }
    }
}

/// Whether `part`, one of the things a call shows, is as the protocol has it
/// in all that this program reads of it: it names its kind, and what that
/// kind is to name is text. ⚠ One that is not still counts for what can be
/// read of it, where it takes the place of nothing.
pub(crate) fn is_whole(part: &Value) -> bool {
    match text(part, "type") {
        None => false,
        Some("content") => Block::read(part.get("content").unwrap_or(&Value::Null)).is_some(),
        Some("diff") => names(part, "path"),
        Some("terminal") => text(part, "terminalId").is_some(),
        Some(_) => true,
    }
}

/// Whether what `of` has under `key` is text, where it has anything there.
pub(crate) fn names(of: &Value, key: &str) -> bool {
    let named = of.get(key);
    named.is_none_or(|named| named.is_string() || named.is_null())
}

/// Whether `part`, one of the things a call shows, says what kind of thing it
/// is: one that does not is as the protocol has none.
pub(crate) fn names_a_kind(part: &Value) -> bool {
    text(part, "type").is_some()
}

/// The next piece of what a call prints, where its agent tells of it as it
/// comes: v1 has no way to, so some do it beside what that has.
fn piece(said: &Value) -> Option<&str> {
    let beside = said.get("_meta")?;
    ["terminal_output_delta", "terminal_output"]
        .iter()
        .find_map(|name| text(beside.get(name)?, "data"))
}

/// How a call is told of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum How {
    /// As one that begins.
    Announced,
    Reported,
    /// By a request to allow it.
    Proposed,
}

/// Puts what was `said` in `field`: whether that is another than it held.
fn set<T: PartialEq>(field: &mut T, said: Option<T>) -> bool {
    match said {
        Some(said) if *field != said => {
            *field = said;
            true
        }
        _ => false,
    }
}

impl Call {
    /// The one with this id, of which nothing else is said yet.
    pub(crate) fn begun(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            ..Self::default()
        }
    }

    /// Takes what its agent `said` of it: whether anything is another than it
    /// was. What is only said again is no news.
    pub(crate) fn hear(&mut self, mut said: Said, how: How) -> bool {
        // ⚠ A list read only in part is no word on what stands: an agent
        // that meant to take its place would have sent one that can be read.
        if said.partly_placed && !self.locations.is_empty() {
            said.locations = None;
        }
        if said.partly_shown && !self.content.is_empty() {
            said.content = None;
        }
        let marks = self.marks;
        // ⚠ Whatever else is said of one that was given up, it is no word of
        // its agent's that it was cancelled.
        self.marks.given_up &= said.status.is_none();
        self.marks.asked_for |= how == How::Proposed;
        let mut news = set(&mut self.title, said.title);
        news |= set(&mut self.tool, said.tool);
        news |= set(&mut self.kind, said.kind);
        news |= set(&mut self.locations, said.locations);
        news |= set(&mut self.input, said.input);
        let ends = said.status.is_some_and(Status::is_over);
        let runs = matches!(said.status, Some(Status::InProgress | Status::Paused));
        self.marks.begun |= ends || runs;
        news |= set(&mut self.status, said.status);
        // ⚠ What it holds as it is announced, or asked for, says what it is
        // for: only what comes of it is what it printed.
        let comes = ends || self.marks.begun && how == How::Reported;
        let shown = said.content.as_ref();
        let shown = shown.map(|parts| parts.iter().any(|part| part.text().is_some()));
        let returned = said.returned.as_ref().map(Option::is_some);
        self.marks.printed_in = match (shown, returned, self.marks.printed_in) {
            (Some(true), Some(true), _) if comes => PrintedIn::Either,
            (Some(true), _, _) if comes => PrintedIn::Content,
            (_, Some(true), _) if comes => PrintedIn::Returned,
            // Taken back, or no longer among what it shows: the other has it.
            (_, Some(false), PrintedIn::Returned | PrintedIn::Either) => PrintedIn::Content,
            (Some(_), _, PrintedIn::Content | PrintedIn::Either) => PrintedIn::Returned,
            (_, _, before) => before,
        };
        news |= set(&mut self.returned, said.returned);
        if how == How::Proposed && !self.refused.is_empty() {
            // It asks anew: the answer to that is what counts.
            self.asked.append(&mut self.refused);
            news = true;
        }
        if let Some(content) = said.content {
            news |= self.holds(content, how);
        }
        if !said.more.is_empty() {
            self.shows_more(said.more);
            news = true;
        }
        // One whose pieces came says all of it at its end, if ever.
        if ends && (shown == Some(true) || returned == Some(true)) {
            news |= self.printed.take_if(|had| !had.terminals).is_some();
        } else if let Some(piece) = said.piece {
            let printed = self.printed.get_or_insert_default();
            printed.add(&piece);
            printed.running = true;
            news = true;
        }
        if ends && let Some(printed) = &mut self.printed {
            printed.running = false;
        }
        // That its agent says so too, once it was given up, is no news.
        let marks = Marks {
            given_up: self.marks.given_up,
            ..marks
        };
        news || self.marks != marks
    }

    /// Adds `more` to what it shows.
    fn shows_more(&mut self, more: Vec<Part>) {
        if self.marks.begun && more.iter().any(|part| part.text().is_some()) {
            self.marks.printed_in = PrintedIn::Content;
        }
        if changes(&more).next().is_some() {
            // ⚠ That is a word on these alone, not on what it asked for.
            let unsaid = |change: &FileChange| changes(&more).all(|said| said != change);
            self.asked.retain(unsaid);
            self.refused.retain(unsaid);
            self.given.clear();
        }
        self.content.extend(more);
    }

    /// Puts `content` in the place of what it shows: whether that is another.
    /// ⚠ Where that has no changes to files, those it gave before stand: an
    /// agent may end a call with a word in the place of its change. Only an
    /// empty list of its own takes them back.
    fn holds(&mut self, content: Vec<Part>, how: How) -> bool {
        let asks = how == How::Proposed;
        let mut news = self.content != content;
        if changes(&content).next().is_some() || content.is_empty() && !asks {
            let asked: Vec<FileChange> = if asks {
                // What a report has said already is not said only here.
                let said = self.gave();
                let said =
                    |change: &&FileChange| said.contains(change) && !self.asked.contains(change);
                let only = changes(&content).filter(|change| !said(change));
                only.cloned().collect()
            } else {
                Vec::new()
            };
            news |= self.asked != asked || !self.refused.is_empty();
            self.asked = asked;
            self.refused.clear();
            self.given.clear();
        } else if self.changes().next().is_some() {
            self.given = self.changes().cloned().collect();
        }
        self.content = content;
        news
    }

    /// Takes what the terminals it shows have `printed` by now.
    pub(crate) fn prints(&mut self, printed: Option<Printed>) -> bool {
        let its = printed.is_some() || self.printed.as_ref().is_some_and(|had| had.terminals);
        its && set(&mut self.printed, Some(printed))
    }

    /// Takes `piece`, the next of what the one terminal it shows prints,
    /// which is `running` on or not.
    pub(crate) fn prints_more(&mut self, piece: &str, running: bool) {
        self.printed.take_if(|had| !had.terminals);
        let printed = self.printed.get_or_insert_default();
        (printed.terminals, printed.running) = (true, running);
        printed.add(piece);
    }

    /// A request to allow it was answered: with a yes to what it was as it was
    /// `asked` for, or with a no.
    pub(crate) fn answered(&mut self, asked: &Self, refused: bool) {
        self.allowed = (!refused).then(|| {
            Arc::new(Self {
                title: asked.title.clone(),
                kind: asked.kind,
                input: asked.input.clone(),
                ..Self::begun(&asked.id)
            })
        });
    }

    /// It was not allowed: what it was to change by now is none of what it
    /// does.
    pub(crate) fn refuse(&mut self) {
        self.refused = self.gave().into_iter().cloned().collect();
    }

    /// It is not to end any more, nor to print: its agent was told to stop, or
    /// did.
    pub(crate) fn give_up(&mut self) {
        self.status = Status::Cancelled;
        self.marks.given_up = true;
        if let Some(printed) = &mut self.printed {
            printed.running = false;
        }
    }

    /// Nothing more is to come of what it prints, though it is over and its
    /// agent never said so: whether that is news.
    pub(crate) fn prints_no_more(&mut self) -> bool {
        let running = self.printed.as_mut().filter(|printed| printed.running);
        running.map(|printed| printed.running = false).is_some()
    }

    /// Whether nothing more is to come of it: it is over, and prints no more.
    pub(crate) fn is_done(&self) -> bool {
        self.status.is_over() && !self.output().running
    }

    /// Whether its agent has not said itself that it is cancelled.
    pub(crate) fn is_given_up(&self) -> bool {
        self.marks.given_up
    }

    /// The changes to files it shows.
    pub fn changes(&self) -> impl Iterator<Item = &FileChange> + Clone {
        changes(&self.content)
    }

    /// The changes to files it last gave.
    fn gave(&self) -> Vec<&FileChange> {
        let shown: Vec<_> = self.changes().collect();
        if shown.is_empty() {
            self.given.iter().collect()
        } else {
            shown
        }
    }

    /// The changes to files it says it makes, or asks to: not one that was
    /// refused.
    pub(crate) fn would_make(&self) -> Vec<&FileChange> {
        let mut all = self.gave();
        all.retain(|change| !self.refused.contains(change));
        all
    }

    /// Those of them that it does not only ask to make: once it is done, that
    /// is each.
    pub(crate) fn tells(&self) -> Vec<&FileChange> {
        let mut all = self.would_make();
        if self.status != Status::Completed {
            all.retain(|change| !self.asked.contains(change));
        }
        all
    }

    /// The changes to files that are its own as it stands. None while all it
    /// has are ones it asks to make: whether it does is yet to be told.
    pub(crate) fn makes(&self) -> Option<Vec<&FileChange>> {
        // ⚠ One given up said no more itself: what it said by then stands.
        if self.status.is_undone() && !self.marks.given_up {
            return Some(Vec::new());
        }
        let own = self.tells();
        (!own.is_empty() || self.would_make().is_empty()).then_some(own)
    }

    /// Whether what it asks to do is another than `before`, but for what
    /// became of it.
    pub(crate) fn asks_other(&self, before: &Self) -> bool {
        self.title != before.title
            || self.tool != before.tool
            || self.kind != before.kind
            || self.input != before.input
            || self.locations != before.locations
            || self.content != before.content
    }

    /// Whether it has been said to run, or to be over.
    pub(crate) fn has_begun(&self) -> bool {
        self.marks.begun
    }

    /// Whether its agent has asked for it to be allowed, whatever came of
    /// that.
    pub(crate) fn was_asked_for(&self) -> bool {
        self.marks.asked_for
    }

    /// What was allowed of it. ⚠ It can be another thing by now: a yes is to
    /// what was asked, not to all that its agent then does under the same id.
    pub(crate) fn allowed(&self) -> Option<&Self> {
        self.allowed.as_deref()
    }

    /// The terminals it shows, by their ids.
    pub(crate) fn terminals(&self) -> impl Iterator<Item = &str> {
        self.content.iter().filter_map(|part| match part {
            Part::Terminal(id) => Some(id.as_str()),
            _ => None,
        })
    }

    pub(crate) fn shows_terminal(&self, terminal: &str) -> bool {
        self.terminals().any(|shown| shown == terminal)
    }

    /// What it printed, however its agent says so: as it came, else as text
    /// it shows that stands in a fence, else as what it returned, else as any
    /// text it shows. ⚠ What it returned is what the model is told, which may
    /// hold words that are for that alone.
    #[must_use]
    pub fn output(&self) -> Output<'_> {
        if let Some(printed) = &self.printed {
            return Output {
                text: Cow::Borrowed(&printed.text),
                more: printed.past + usize::from(printed.open),
                running: printed.running,
            };
        }
        let joined = |all: Vec<&str>| (!all.is_empty()).then(|| Cow::Owned(all.join("\n")));
        let shown = || self.content.iter().filter_map(Part::text);
        let fenced = || joined(shown().map(in_a_fence).collect::<Option<_>>()?);
        let returned = || self.returned.as_deref().map(Cow::Borrowed);
        let text = match self.marks.printed_in {
            PrintedIn::Nothing => None,
            PrintedIn::Returned => returned(),
            PrintedIn::Content => fenced().or_else(|| joined(shown().collect())),
            PrintedIn::Either => fenced().or_else(returned),
        };
        Output {
            text: text.unwrap_or_default(),
            ..Output::default()
        }
    }
}

fn changes(content: &[Part]) -> impl Iterator<Item = &FileChange> + Clone {
    content.iter().filter_map(|part| match part {
        Part::Change(change) => Some(change),
        _ => None,
    })
}

/// What stands in the fence of `text`, when that is one block of code.
fn in_a_fence(text: &str) -> Option<&str> {
    let opened = text.trim_start_matches('`');
    let fence = &text[..text.len() - opened.len()];
    let (_, rest) = opened.split_once('\n')?;
    let inside = rest.trim_end().strip_suffix(fence)?;
    let one = fence.len() >= 3
        && (inside.is_empty() || inside.ends_with('\n'))
        && !inside.lines().any(|line| line.starts_with(fence));
    one.then_some(inside)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// `call` once its agent said `said` of it, as v2 has it where that
    /// `takes_back` what is null: whether that was news.
    fn hears(call: &mut Call, said: &Value, takes_back: bool, how: How) -> bool {
        let parts = |part: &Value| Part::read(part).into_iter().collect();
        call.hear(Said::read(said, takes_back, parts, is_whole), how)
    }

    #[test]
    fn a_call_reports_each_diff_and_one_that_names_no_file() {
        let mut call = Call::begun("t");
        let said = json!({"content":[
            {"type":"diff","path":"/a","oldText":"1","newText":"2"},
            {"type":"diff","path":"/new","oldText":null,"newText":"x"},
            {"type":"diff","path":"/to","oldPath":"/from","operation":"move"},
            {"type":"diff","operation":"_custom"},
            {"type":"content","content":{"type":"text","text":"/not/a/diff"}},
        ]});
        assert!(hears(&mut call, &said, false, How::Reported));
        let of = |said: &str| Some(said.to_owned());
        let changes = [
            FileChange {
                path: of("/a"),
                old_text: of("1"),
                new_text: of("2"),
                ..FileChange::default()
            },
            FileChange {
                path: of("/new"),
                new_text: of("x"),
                ..FileChange::default()
            },
            FileChange {
                path: of("/to"),
                old_path: of("/from"),
                operation: Some(Operation::Move),
                ..FileChange::default()
            },
            FileChange {
                operation: Some(Operation::Other("_custom".to_owned())),
                ..FileChange::default()
            },
        ];
        assert!(call.changes().eq(&changes));
        assert_eq!(call.makes(), Some(changes.iter().collect()));
        // Content that is no list is not said: what it had stands.
        assert!(!hears(
            &mut call,
            &json!({"content":"/a"}),
            true,
            How::Reported
        ));
        assert_eq!(call.changes().count(), 4);
    }

    /// ⚠ What a call shows, and where it is, stand where a list told in
    /// their place holds something that is not as the protocol has it: only
    /// one that can be read whole takes their place. Told where nothing
    /// stands, a list counts for what can be read of it.
    #[test]
    fn a_list_only_partly_read_takes_no_place_of_what_a_call_shows() {
        let shown = json!({"content":[{"type":"diff","path":"/a","oldText":"1","newText":"2"}],
            "locations":[{"path":"/a","line":3}]});
        let other = json!({"type":"diff","path":"/b","newText":"x"});
        let partly = [
            json!({"content":[{"type":"diff","path":5}]}),
            json!({"content":[other, {"type":"diff","path":5}]}),
            json!({"content":[other, 5]}),
            json!({"content":[other, null]}),
            json!({"content":[other, {}]}),
            json!({"content":[other, {"type":"content","content":{"type":"text","text":5}}]}),
            json!({"content":[other, {"type":"content"}]}),
            json!({"content":[other, {"type":"terminal"}]}),
            json!({"content":[other, {"type":"terminal","terminalId":5}]}),
            json!({"locations":[{"path":"/b"},{"path":5}]}),
            json!({"locations":[{"path":"/b"},{"line":4}]}),
            json!({"locations":[{"path":"/b"},5]}),
        ];
        for said in &partly {
            let mut first = Call::begun("t");
            assert!(hears(&mut first, said, true, How::Reported), "{said}");
            let mut call = Call::begun("t");
            hears(&mut call, &shown, true, How::Reported);
            let stood = (call.content.clone(), call.locations.clone());
            assert!(!hears(&mut call, said, true, How::Reported), "{said}");
            assert_eq!(
                (call.content.clone(), call.locations.clone()),
                stood,
                "{said}"
            );
            assert_eq!(call.changes().count(), 1, "{said}");
        }
        // One read whole takes the place: also where it names no file, is of
        // a kind that is not known, or holds nothing.
        for said in [
            json!({"content":[{"type":"diff","operation":"_custom"}]}),
            json!({"content":[{"type":"hologram","depth":5}]}),
            json!({"content":[]}),
            json!({"locations":[{"path":"/b"}]}),
            json!({"locations":[]}),
        ] {
            let mut call = Call::begun("t");
            hears(&mut call, &shown, true, How::Reported);
            assert!(hears(&mut call, &said, true, How::Reported), "{said}");
        }
    }

    /// Null takes back what was said in v2, and says nothing in v1. Whatever
    /// has another type than the protocol's says nothing in either.
    #[test]
    fn what_is_null_is_taken_back_only_where_the_protocol_says_so() {
        let whole = json!({"title":"Run","name":"sh","kind":"execute","status":"completed",
            "locations":[{"path":"/a","line":3}],"rawInput":{"command":"ls"},"rawOutput":"b",
            "content":[{"type":"content","content":{"type":"text","text":"c"}}]});
        let nulls = |said: &Value| {
            let keys = said.as_object().unwrap().keys();
            keys.map(|key| (key.clone(), Value::Null))
                .collect::<Value>()
        };
        let odd = json!({"title":1,"name":{},"kind":[],"status":true,"locations":"/a",
            "content":{"type":"content"}});
        for takes_back in [false, true] {
            let mut call = Call::begun("t");
            assert!(hears(&mut call, &whole, takes_back, How::Reported));
            let had = call.clone();
            // What is only said again is no news.
            assert!(!hears(&mut call, &whole, takes_back, How::Reported));
            assert!(!hears(&mut call, &odd, takes_back, How::Reported));
            assert_eq!(call, had);
            let news = hears(&mut call, &nulls(&whole), takes_back, How::Reported);
            assert_eq!(news, takes_back);
            if takes_back {
                assert_eq!(call.output(), Output::default());
                let marks = call.marks;
                assert_eq!(
                    call,
                    Call {
                        marks,
                        ..Call::begun("t")
                    }
                );
            } else {
                assert_eq!(call, had);
            }
        }
    }

    /// ⚠ A change that is only asked for is nobody's yet, and one that was not
    /// allowed, or that failed, was never made.
    #[test]
    fn a_change_is_a_calls_own_once_it_is_made() {
        let diff = |path: &str| json!([{"type":"diff","path":path,"newText":"x"}]);
        let made = |call: &Call| {
            let made = call.makes()?;
            Some(made.iter().filter_map(|made| made.path.clone()).collect())
        };
        let paths = |of: &[&str]| Some(of.iter().map(|&path| path.to_owned()).collect::<Vec<_>>());
        let asked = || {
            let mut call = Call::begun("t");
            hears(
                &mut call,
                &json!({"status":"pending","content":diff("/a")}),
                false,
                How::Proposed,
            );
            call
        };
        assert_eq!(made(&asked()), None);

        let mut done = asked();
        hears(
            &mut done,
            &json!({"status":"in_progress"}),
            false,
            How::Reported,
        );
        assert_eq!(made(&done), None);
        hears(
            &mut done,
            &json!({"status":"completed"}),
            false,
            How::Reported,
        );
        assert_eq!(made(&done), paths(&["/a"]));

        let mut refused = asked();
        refused.refuse();
        assert_eq!(made(&refused), paths(&[]));
        // Another it reports after that is one it makes.
        hears(
            &mut refused,
            &json!({"content":diff("/b")}),
            false,
            How::Reported,
        );
        assert_eq!(made(&refused), paths(&["/b"]));

        for undone in ["failed", "cancelled"] {
            let mut call = Call::begun("t");
            hears(
                &mut call,
                &json!({"content":diff("/a")}),
                false,
                How::Reported,
            );
            assert_eq!(made(&call), paths(&["/a"]));
            hears(&mut call, &json!({"status":undone}), false, How::Reported);
            assert_eq!(made(&call), paths(&[]), "{undone}");
        }
    }

    /// A word for its state that nobody here can read is not that it is over.
    #[test]
    fn a_state_that_is_not_known_is_no_end() {
        let mut call = Call::begun("t");
        for (said, status) in [
            ("in_progress", Status::InProgress),
            ("_waiting_for_review", Status::InProgress),
            ("done", Status::InProgress),
            ("paused", Status::Paused),
            ("completed", Status::Completed),
        ] {
            hears(&mut call, &json!({"status":said}), true, How::Reported);
            assert_eq!(call.status, status, "{said}");
            assert_eq!(call.status.is_over(), said == "completed", "{said}");
        }
    }
}
