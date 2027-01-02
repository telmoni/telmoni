//! Read one or two recorded answers without changing where chat input goes.

use super::bars::apart;
use super::transcript::{Block, Passage, Place, words};
use super::{AGAIN, Interactive, Key, Paint, Row, View, Who};
use crate::chat::lines;
use crate::text::{cut_at, is_drawn_wide, printable, width};

const EMPTY: &str = "No replies ready yet";

pub(crate) struct Reply {
    number: usize,
    id: String,
    signed: String,
    text: String,
    status: &'static str,
}

impl Reply {
    pub(crate) fn new(
        number: usize,
        id: &str,
        signed: &str,
        text: &str,
        status: &'static str,
    ) -> Option<Self> {
        let text = lines(text);
        (!text.trim().is_empty()).then(|| Self {
            number,
            id: id.to_owned(),
            signed: printable(signed),
            text,
            status,
        })
    }

    /// The author can have changed names since signing this answer.
    fn author(&self, who: &Who, room: usize) -> String {
        let Some(agent) = who.agent(&self.id) else {
            return cut_at(&self.signed, room);
        };
        let whole = agent.signed(&self.signed);
        if width(&whole) <= room {
            whole
        } else if agent.twin
            || whole == agent.name
            || whole
                .strip_prefix(&agent.name)
                .is_some_and(|rest| rest.starts_with(" · "))
        {
            who.called(agent, room)
        } else {
            cut_at(&whole, room)
        }
    }
}

#[derive(Default)]
pub(super) struct Replies {
    /// All record entries examined, including those that aren't answers.
    seen: usize,
    all: Vec<Reply>,
    /// Indices into all, first for everyone together, then for each author
    /// in order of first appearance. A signature can change between turns.
    filters: Vec<Vec<usize>>,
    reader: Option<Reader>,
}

impl Interactive {
    pub(crate) fn replies(&self, count: usize, read: impl Fn(usize) -> Option<Reply>) {
        let mut view = self.view();
        let list = &mut view.replies;
        let before = list.all.len();
        for reply in (list.seen..count).filter_map(read) {
            let at = list.all.len();
            if at == 0 {
                list.filters.push(Vec::new());
            }
            let author = list
                .filters
                .iter_mut()
                .skip(1)
                .find(|group| list.all[group[0]].id == reply.id);
            match author {
                Some(group) => group.push(at),
                None => list.filters.push(vec![at]),
            }
            list.filters[0].push(at);
            list.all.push(reply);
        }
        list.seen = count;
        if before != list.all.len() {
            if view.hint == EMPTY {
                view.hint.clear();
            }
            view.dirty = true;
        }
    }
}

struct Reader {
    filter: usize,
    here: Pane,
    selection: Selection,
    paused: bool,
    /// Automatic jumps to a question or notice don't change this.
    back: Option<Place>,
}

/// Only the selected answers have a layout. Scrolling and background
/// updates reuse it until the terminal width or the agent's colour changes.
struct Pane {
    at: usize,
    top: Passage,
    layout: (usize, bool, Paint),
    rows: Block,
}

impl Pane {
    fn new(at: usize) -> Self {
        Self {
            at,
            top: Passage::Text(0, 0),
            layout: (0, false, Paint::PLAIN),
            rows: Vec::new(),
        }
    }

    fn layout(&mut self, reply: &Reply, who: &Who, width: usize) -> usize {
        let paint = who.paint(&reply.id);
        let layout = (width, is_drawn_wide(), paint);
        if self.layout != layout {
            self.rows = words(reply.text.trim_matches('\n'), width, Some(paint));
            self.layout = layout;
        }
        self.top.at(&self.rows)
    }

    fn draw(
        &mut self,
        rows: &mut Vec<Row>,
        reply: &Reply,
        who: &Who,
        label: &str,
        height: usize,
        wide: usize,
    ) {
        let paint = who.paint(&reply.id);
        let top = self.layout(reply, who, wide + 1);
        let page = height - 1;
        let pages = self.rows.len().div_ceil(page);
        let number = (top + page).div_ceil(page).min(pages);
        let count = Row::of(Paint::PLAIN, format!("{number}/{pages}"));
        let prefix = format!("{label}#{} ", reply.number);
        let status = if reply.status.is_empty() {
            String::new()
        } else {
            format!(" {}", reply.status)
        };
        let space = wide.saturating_sub(prefix.len() + status.len() + count.width() + 2);
        let name = reply.author(who, space.max(4));
        let heading = Row::of(Paint::BOLD, prefix)
            .with(paint.bold(), name)
            .with(Paint::WARNS, status);
        let end = rows.len() + height;
        rows.push(apart(heading, count, wide));
        rows.extend(
            self.rows[top..]
                .iter()
                .take(page)
                .map(|(_, row)| row.clone()),
        );
        rows.resize(end, Row::default());
    }

    fn scroll(&mut self, key: &Key, top: usize, page: usize) {
        // A larger pane can now have space below the last line. Keep the
        // passage at its top rather than pulling earlier text into view.
        let last = self.rows.len().saturating_sub(page).max(top);
        let next = match key {
            Key::Up => top.saturating_sub(1),
            Key::Down => top + 1,
            Key::PageUp => top.saturating_sub(page),
            _ => top + page,
        };
        let next = next.min(last);
        if next != top {
            self.top = self.rows[next].0;
        }
    }
}

#[derive(Default)]
enum Selection {
    #[default]
    None,
    Here,
    Marked(Pane),
    Pair {
        a: Pane,
        focus: Side,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    A,
    B,
}

impl Reader {
    /// On a jump only the marked passage travels with us.
    fn jump(&mut self, at: usize) {
        if self.here.at == at {
            return;
        }
        let before = std::mem::replace(&mut self.here, Pane::new(at));
        self.selection = match std::mem::take(&mut self.selection) {
            Selection::Here => Selection::Marked(before),
            Selection::Marked(marked) if marked.at == at => {
                self.here = marked;
                Selection::Here
            }
            selection => selection,
        };
    }

    fn select(&mut self, group: &[usize]) {
        self.selection = match std::mem::take(&mut self.selection) {
            Selection::None => Selection::Here,
            Selection::Here => Selection::None,
            Selection::Marked(a) => Selection::Pair { a, focus: Side::B },
            Selection::Pair { mut a, focus } => {
                if focus == Side::A {
                    std::mem::swap(&mut a, &mut self.here);
                    if group.binary_search(&self.here.at).is_err() {
                        self.filter = 0;
                    }
                }
                Selection::Marked(a)
            }
        };
    }

    fn key(&mut self, key: &Key, view: &View) {
        let list = &view.replies;
        let group = &list.filters[self.filter];
        match key {
            Key::Text(' ') => self.select(group),
            Key::Left | Key::Right => {
                let left = matches!(key, Key::Left);
                if let Selection::Pair { focus, .. } = &mut self.selection {
                    *focus = if left { Side::A } else { Side::B };
                } else {
                    let i = group.partition_point(|&at| at < self.here.at);
                    let i = if left {
                        i.saturating_sub(1)
                    } else {
                        (i + 1).min(group.len() - 1)
                    };
                    self.jump(group[i]);
                }
            }
            Key::Next if !matches!(self.selection, Selection::Pair { .. }) => {
                self.filter = (self.filter + 1) % list.filters.len();
                let group = &list.filters[self.filter];
                let end = group.partition_point(|&at| at <= self.here.at);
                self.jump(group[end.saturating_sub(1)]);
            }
            Key::Up | Key::Down | Key::PageUp | Key::PageDown => {
                let (width, height) = view.size;
                let room = super::body_height(height);
                let (pane, height) = match &mut self.selection {
                    Selection::Pair { a, focus: Side::A } => (a, room / 2),
                    Selection::Pair { .. } => (&mut self.here, room - room / 2),
                    _ => (&mut self.here, room),
                };
                let top = pane.layout(&list.all[pane.at], &view.who, width);
                pane.scroll(key, top, height - 1);
            }
            _ => {}
        }
    }
}

impl Replies {
    pub(super) fn focused(&self) -> Option<&str> {
        let reader = self.reader.as_ref().filter(|r| !r.paused)?;
        let pane = match &reader.selection {
            Selection::Pair { a, focus: Side::A } => a,
            _ => &reader.here,
        };
        Some(&self.all[pane.at].text)
    }

    pub(super) fn reading(&self) -> bool {
        self.reader.as_ref().is_some_and(|reader| !reader.paused)
    }

    pub(super) fn paused(&self) -> bool {
        self.reader.as_ref().is_some_and(|reader| reader.paused)
    }

    pub(super) fn shortcut(&self) -> String {
        match self.all.len() {
            _ if self.reader.is_some() => "Ctrl-G · back to replies".to_owned(),
            1 => "Ctrl-G · 1 reply".to_owned(),
            n => format!("Ctrl-G · {n} replies"),
        }
    }

    /// An intentional scroll or send while paused picks a new return point.
    pub(super) fn moved(&mut self) {
        if let Some(reader) = &mut self.reader {
            reader.back = None;
        }
    }
}

impl View {
    pub(super) fn pause_reader(&mut self) {
        self.leave_details();
        if let Some(reader) = &mut self.replies.reader
            && !reader.paused
        {
            reader.paused = true;
            reader.back = self.place;
            self.chat_since = None;
        }
    }

    pub(super) fn read_key(&mut self, key: &Key) {
        let mut reader = self.replies.reader.take();
        if let Some(current) = &mut reader
            && !current.paused
        {
            if matches!(key, Key::Replies) {
                self.chat_since = None;
                return;
            }
            current.key(key, self);
        } else {
            let Some(at) = self.replies.all.len().checked_sub(1) else {
                self.hint = EMPTY.into();
                return;
            };
            self.hint.clear();
            self.resolve_scroll();
            let current = reader.get_or_insert(Reader {
                filter: 0,
                here: Pane::new(at),
                selection: Selection::None,
                paused: false,
                back: None,
            });
            current.paused = false;
            if let Some(back) = current.back.take() {
                self.place = Some(back);
            }
        }
        self.replies.reader = reader;
    }

    /// The transcript and message box give way to the answers and their keys.
    pub(super) fn read_rows(
        &mut self,
        rows: &mut Vec<Row>,
        room: usize,
        wide: usize,
        rule: Option<Row>,
    ) {
        let list = &mut self.replies;
        let Some(reader) = &mut list.reader else {
            return;
        };
        let here = &mut reader.here;
        let mut pane = |pane: &mut Pane, label: &str, height: usize| {
            pane.draw(rows, &list.all[pane.at], &self.who, label, height, wide);
        };
        let (keys, summary) = if let Selection::Pair { a, focus } = &mut reader.selection {
            pane(
                a,
                if *focus == Side::A { "* A  " } else { "  A  " },
                room / 2,
            );
            pane(
                here,
                if *focus == Side::B { "* B  " } else { "  B  " },
                room - room / 2,
            );
            (
                "←/→ focus   PgUp/PgDn read   Space remove".to_owned(),
                "Compare A and B".to_owned(),
            )
        } else {
            let (label, mark, action) = match &reader.selection {
                Selection::Here => ("* A  ", "   A marked".to_owned(), "clear A"),
                Selection::Marked(a) => ("", format!("   A #{}", list.all[a.at].number), "compare"),
                _ => ("", String::new(), "mark A"),
            };
            pane(here, label, room);
            let group = &list.filters[reader.filter];
            let i = group.partition_point(|&at| at <= here.at);
            let position = format!(" {i}/{}{mark}", group.len());
            let room = wide.saturating_sub(width(&position));
            let author = if reader.filter == 0 {
                "All".to_owned()
            } else {
                let reply = &list.all[here.at];
                reply.author(&self.who, room)
            };
            let summary = format!("{author}{position}");
            (
                format!("Tab agent   ←/→ jump   Space {action}   PgUp/PgDn read"),
                summary,
            )
        };
        rows.extend(rule.clone());
        rows.push(Row::of(Paint::BOLD, format!("Ctrl-G back   {keys}   Ctrl-Y copy")).cut(wide));
        rows.extend(rule);
        let summary = if self.ends_next.is_some() {
            AGAIN
        } else if self.feedback.is_empty() {
            &summary
        } else {
            self.feedback
        };
        rows.push(self.who.foot(summary, None, &[], wide));
    }
}
