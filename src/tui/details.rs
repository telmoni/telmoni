//! Inspect one transcript entry without moving the chat underneath it.
//! Only a target that finished painting before the key arrived can be copied.

use std::time::Instant;

use super::transcript::{Block, Entry, Part, Passage, Place};
use super::{AGAIN, Frame, Interactive, Key, Paint, Row, View, body_height};

const LIMIT: usize = 64 * 1024;

pub(super) struct Inspect {
    at: usize,
    top: Passage,
    part: Part,
    rows: Block,
}

impl Entry {
    fn selectable(&self) -> bool {
        self.is_shown()
            && matches!(
                self,
                Self::Asked { .. }
                    | Self::Said { .. }
                    | Self::Called { .. }
                    | Self::Change { .. }
                    | Self::Sent(_)
            )
    }

    fn first(&self, open: bool) -> Part {
        match self {
            Self::Called { tool, .. } if open && !tool.command && !tool.changes.is_empty() => {
                Part::Diff(0)
            }
            Self::Change { .. } => Part::Diff(0),
            _ => Part::Title,
        }
    }
}

impl View {
    pub(super) fn message<'a>(&'a self, at: usize, text: &'a str) -> &'a str {
        if self.inspect.is_some()
            && let Some(full) = self.originals.get(&at)
        {
            return full;
        }
        text
    }

    pub(super) fn reflow(&mut self) {
        self.layouts.clear();
        if let Some(item) = &mut self.inspect {
            item.rows.clear();
        }
    }

    // A frame may still be in the painter while a call changes or a key
    // selects a different item. Never let that frame arm the new target.
    pub(super) fn new_target(&mut self) {
        self.target = self.target.wrapping_add(1);
        self.painted_target = None;
        self.feedback = "";
    }

    pub(super) fn published(&mut self, frame: &Frame) {
        if frame.target == Some(self.target) {
            self.painted_target.get_or_insert_with(Instant::now);
        }
    }

    fn ready(&self, at: Instant) -> bool {
        self.painted_target.is_some_and(|since| at >= since)
            && self.size.0 >= 32
            && self.size.1 >= 8
    }

    pub(super) fn replace_tool(&mut self, i: usize, row: Entry) {
        // An index can come to name a different file. Fall back to the
        // heading until the new contents have been shown.
        if let Some(item) = &mut self.inspect
            && item.at == i
        {
            if let Part::Diff(n) = item.part
                && let (Entry::Called { tool: old, .. }, Entry::Called { tool: new, .. }) =
                    (&self.entries[i], &row)
                && old.changes.get(n) != new.changes.get(n)
            {
                item.part = Part::Title;
                item.top = Passage::Heading;
            }
            if item.part == Part::Title {
                item.part = row.first(self.open.contains(&i));
            }
        }
        self.entries[i] = row;
        self.revised(i);
    }

    pub(super) fn revised(&mut self, at: usize) {
        self.layouts.remove(&(at + 1));
        if let Some(item) = &mut self.inspect
            && item.at == at
        {
            item.rows.clear();
            self.new_target();
            if !self.entries[at].selectable() {
                self.leave_details();
            }
        }
    }

    pub(super) fn inspect_here(&mut self) {
        let end = self
            .resolve_scroll()
            .or(self.visible)
            .and_then(|v| v.bottom)
            .map_or(0, |p| {
                p.block.saturating_sub(usize::from(p.row == Passage::Gap))
            });
        let at = self.entries[..end]
            .iter()
            .rposition(Entry::selectable)
            .or_else(|| self.entries.iter().position(Entry::selectable));
        if let Some(at) = at {
            self.inspect_at(at);
        } else {
            self.hint = "Nothing to inspect yet".into();
        }
    }

    fn inspect_at(&mut self, at: usize) {
        self.new_target();
        self.hint.clear();
        self.inspect = Some(Inspect {
            at,
            top: Passage::Heading,
            part: self.entries[at].first(self.open.contains(&at)),
            rows: Vec::new(),
        });
    }

    pub(super) fn leave_details(&mut self) {
        if self.inspect.take().is_some() {
            self.new_target();
            self.chat_since = None;
        }
    }

    fn layout_detail(&mut self) {
        let Some(item) = &self.inspect else { return };
        if item.rows.is_empty() {
            let rows = self.block(item.at + 1, self.size.0, false);
            let top = item.top.at(&rows);
            let place = Place {
                block: item.at + 1,
                row: item.top,
            };
            let passage = rows[top].0;
            let held = self.still_here(place, passage);
            let item = self.inspect.as_mut().unwrap();
            if !held {
                item.top = passage;
            }
            item.rows = rows;
        }
    }

    pub(super) fn detail_key(&mut self, key: Key, when: Instant) {
        self.feedback = "";
        let at = self.inspect.as_ref().unwrap().at;
        match key {
            Key::Details => self.leave_details(),
            Key::Left | Key::Right => {
                let next = if matches!(key, Key::Left) {
                    self.entries[..at].iter().rposition(Entry::selectable)
                } else {
                    self.entries[at + 1..]
                        .iter()
                        .position(Entry::selectable)
                        .map(|i| at + 1 + i)
                };
                if let Some(next) = next {
                    self.inspect_at(next);
                }
            }
            Key::Text(' ')
                if self.ready(when)
                    && matches!(self.entries[at], Entry::Called { .. } | Entry::Sent(_)) =>
            {
                if !self.open.remove(&at) {
                    self.open.insert(at);
                }
                self.layouts.remove(&(at + 1));
                self.inspect_at(at);
            }
            Key::Next if self.open.contains(&at) => {
                let Entry::Called { tool, .. } = &self.entries[at] else {
                    return;
                };
                if tool.changes.is_empty() {
                    return;
                }
                let item = self.inspect.as_mut().unwrap();
                item.part = match item.part {
                    Part::Diff(i) if i + 1 < tool.changes.len() => Part::Diff(i + 1),
                    Part::Diff(_) if tool.command => Part::Title,
                    _ => Part::Diff(0),
                };
                item.top = Passage::Part(item.part, 0, 0);
                self.new_target();
            }
            Key::Up | Key::Down | Key::PageUp | Key::PageDown => {
                self.layout_detail();
                let item = self.inspect.as_mut().unwrap();
                let page = body_height(self.size.1);
                let top = item.top.at(&item.rows);
                let next = match key {
                    Key::Up => top.saturating_sub(1),
                    Key::Down => top + 1,
                    Key::PageUp => top.saturating_sub(page),
                    _ => top + page,
                };
                let next = next.min(item.rows.len().saturating_sub(page).max(top));
                if next != top {
                    item.top = item.rows[next].0;
                }
            }
            _ => {}
        }
    }

    fn label(&self, item: &Inspect) -> String {
        let diff = |lines: &[String], i, n| {
            let path = lines
                .first()
                .map_or("", String::as_str)
                .trim_start_matches("± ");
            format!("Diff {i}/{n} · {path}")
        };
        match &self.entries[item.at] {
            Entry::Asked { .. } => "Message · You".into(),
            Entry::Said { name, .. } => format!("Message · {name}"),
            Entry::Change { lines, .. } => diff(lines, 1, 1),
            Entry::Called { tool, .. } if self.open.contains(&item.at) => match item.part {
                Part::Diff(n) => diff(&tool.changes[n], n + 1, tool.changes.len()),
                _ if tool.command => "Command".into(),
                _ => "Tool · Space closes".into(),
            },
            Entry::Called { .. } => "Tool · Space opens".into(),
            Entry::Sent(_) => "Hand-off".into(),
            _ => String::new(),
        }
    }

    pub(super) fn detail_rows(
        &mut self,
        rows: &mut Vec<Row>,
        room: usize,
        wide: usize,
        rule: Option<Row>,
    ) {
        self.layout_detail();
        let item = self.inspect.as_ref().unwrap();
        let top = item.top.at(&item.rows);
        let end = rows.len() + room;
        rows.extend(
            item.rows
                .iter()
                .skip(top)
                .take(room)
                .map(|(_, row)| row.clone()),
        );
        rows.resize(end, Row::default());
        rows.extend(rule.clone());
        let keys =
            "Ctrl-O back   ←/→ jump   Space open/close   Tab part   Ctrl-Y copy   PgUp/PgDn read";
        rows.push(Row::of(Paint::BOLD, keys).cut(wide));
        rows.extend(rule);
        let label = if self.ends_next.is_some() {
            AGAIN.to_owned()
        } else if self.feedback.is_empty() {
            self.label(item)
        } else {
            self.feedback.to_owned()
        };
        let pos = format!("{}/{}", top + 1, item.rows.len());
        rows.push(super::bars::apart(
            Row::of(Paint::BOLD, format!("* {label}")),
            Row::of(Paint::DIM, pos),
            wide,
        ));
    }

    fn selection(&self) -> Result<String, &'static str> {
        const BIG: &str = "Over 64 KiB · nothing copied";
        const NONE: &str = "No copy target";
        let text = |s: &str| match s.len() {
            0 => Err("Nothing to copy"),
            1..=LIMIT => Ok(s.to_owned()),
            _ => Err(BIG),
        };
        let diff = |lines: &[String]| {
            let mut size = lines.len().saturating_sub(1);
            for line in lines {
                size = size.saturating_add(line.len());
                if size > LIMIT {
                    return Err(BIG);
                }
            }
            Ok(lines.join("\n"))
        };
        if let Some(reply) = self.replies.focused() {
            return text(reply);
        }
        let item = self.inspect.as_ref().ok_or(NONE)?;
        let at = item.at;
        match &self.entries[at] {
            Entry::Asked { text: s, .. } | Entry::Said { text: s, .. } => text(self.message(at, s)),
            Entry::Change { lines, .. } => diff(lines),
            Entry::Called { tool, .. } if self.open.contains(&at) => match item.part {
                Part::Diff(n) => diff(&tool.changes[n]),
                Part::Title if tool.command => text(&tool.label),
                _ => Err(NONE),
            },
            _ => Err(NONE),
        }
    }
}

impl Interactive {
    fn copy_to_terminal(&self, text: &str) -> &'static str {
        let Some(copy) = self.clipboard else {
            return "Clipboard unavailable";
        };
        let _draw = self
            .painter
            .as_ref()
            .map(|p| p.lock().expect("terminal painter"));
        match copy(text) {
            Ok(()) => "Copy requested",
            Err(_) => "Clipboard write failed",
        }
    }

    pub(super) fn copy(&self, at: Instant) {
        let mut view = self.view();
        if !view.ready(at) {
            return;
        }
        let feedback = match view.selection() {
            Err(why) => why,
            Ok(text) => {
                let target = view.target;
                drop(view);
                let result = self.copy_to_terminal(&text);
                view = self.view();
                if view.target != target {
                    return;
                }
                result
            }
        };
        view.feedback = feedback;
        view.dirty = true;
    }
}
