use crate::{
    diff::LineDiff,
    edit::{ChangeSet, EditBatch, Replacement, TextEdit, apply_batch},
    editing::{Editing, EditingOptions, Indentation},
    layout::LineLayout,
};
use ropey::Rope;
use std::{
    cell::OnceCell,
    collections::{BTreeSet, VecDeque},
    fs,
    io::{self, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

impl Selection {
    pub fn cursor(position: usize) -> Self {
        Self {
            anchor: position,
            head: position,
        }
    }

    pub fn range(self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
}

struct Snapshot {
    text: Rope,
    selections: Vec<Selection>,
    revision: usize,
}

struct HistoryEntry {
    snapshot: Snapshot,
    batches: Vec<ReversibleBatch>,
}

struct ReversibleBatch {
    forward: EditBatch,
    inverse: EditBatch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Typing,
    Backspace,
    Command,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
    LineStart,
    LineEnd,
    Start,
    End,
}

pub struct Buffer {
    text: Rope,
    selections: Vec<Selection>,
    has_selection: bool,
    pub path: Option<PathBuf>,
    saved: Option<Rope>,
    saved_revision: usize,
    revision: usize,
    version: usize,
    diff: OnceCell<LineDiff>,
    crlf: bool,
    detected_indent: Indentation,
    editing: Editing,
    undo: VecDeque<HistoryEntry>,
    redo: VecDeque<HistoryEntry>,
    group: Option<(Edit, Instant)>,
    goal_columns: Vec<usize>,
    goal_wrap: Option<usize>,
}

struct PlannedEdit {
    range: Range<usize>,
    replacement: Replacement,
    inserted: usize,
    selection: Selection,
}

impl PlannedEdit {
    fn replace(range: Range<usize>, replacement: Replacement, inserted: usize) -> Self {
        Self {
            range,
            replacement,
            inserted,
            selection: Selection::cursor(inserted),
        }
    }

    fn insert(range: Range<usize>, text: &str) -> Self {
        Self::replace(range, Replacement::from(text), text.chars().count())
    }

    fn delete(range: Range<usize>) -> Self {
        Self::replace(range, Replacement::Empty, 0)
    }

    fn select(self, selection: Selection) -> Self {
        Self { selection, ..self }
    }
}

impl Buffer {
    pub fn new(path: Option<PathBuf>) -> io::Result<Self> {
        let saved = path.as_deref().map(read_file).transpose()?.flatten();
        let text = saved.clone().unwrap_or_default();
        let crlf = text
            .lines()
            .find(|line| line.get_char(line.len_chars().saturating_sub(1)) == Some('\n'))
            .is_some_and(|line| line.len_chars() >= 2 && line.char(line.len_chars() - 2) == '\r');
        let indent = detect_indent(&text);
        Ok(Self {
            text,
            path,
            saved,
            saved_revision: 0,
            revision: 0,
            version: 0,
            diff: OnceCell::new(),
            crlf,
            detected_indent: indent,
            editing: EditingOptions::default().resolve(indent),
            selections: vec![Selection::cursor(0)],
            has_selection: false,
            undo: VecDeque::new(),
            redo: VecDeque::new(),
            group: None,
            goal_columns: Vec::new(),
            goal_wrap: None,
        })
    }

    pub fn title(&self) -> String {
        self.path
            .as_ref()
            .map_or_else(|| "[scratch]".into(), |path| path.display().to_string())
    }

    pub fn dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    pub fn text(&self) -> &Rope {
        &self.text
    }

    pub fn version(&self) -> usize {
        self.version
    }

    pub fn line_diff(&self) -> Option<&LineDiff> {
        self.dirty().then(|| {
            self.diff
                .get_or_init(|| LineDiff::between(self.saved.as_ref(), &self.text))
        })
    }

    pub fn disk_changed(&self) -> io::Result<bool> {
        match &self.path {
            Some(path) => Ok(read_file(path)? != self.saved),
            None => Ok(false),
        }
    }

    pub fn save(&mut self, path: PathBuf, force: bool) -> io::Result<()> {
        let previous = if force {
            None
        } else {
            let on_disk = read_file(&path)?;
            let expected = if self.path.as_ref() == Some(&path) {
                self.saved.as_ref()
            } else {
                None
            };
            if on_disk.as_ref() != expected {
                return Err(io::Error::other(
                    "File exists or changed on disk. Use Reload File or Overwrite File.",
                ));
            }
            on_disk
        };
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("Missing parent directory"))?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        self.text.write_to(file.as_file_mut())?;
        file.as_file_mut().flush()?;
        if let Ok(metadata) = fs::metadata(&path) {
            file.as_file().set_permissions(metadata.permissions())?;
        }
        file.as_file().sync_all()?;
        if !force && previous.is_none() {
            file.persist_noclobber(&path).map_err(|error| error.error)?;
        } else {
            if !force && read_file(&path)? != previous {
                return Err(io::Error::other("File changed while saving"));
            }
            file.persist(&path).map_err(|error| error.error)?;
        }
        self.path = Some(path);
        self.saved = Some(self.text.clone());
        self.saved_revision = self.revision;
        self.diff.take();
        self.group = None;
        Ok(())
    }

    pub fn has_selection(&self) -> bool {
        self.has_selection
    }

    pub fn selections(&self) -> &[Selection] {
        &self.selections
    }

    pub fn selected_text(&self) -> Option<String> {
        let mut ranges: Vec<_> = self
            .selections
            .iter()
            .map(|selection| selection.range())
            .filter(|range| !range.is_empty())
            .collect();
        ranges.sort_by_key(|range| range.start);
        (!ranges.is_empty()).then(|| {
            ranges
                .into_iter()
                .map(|range| self.text.slice(range).to_string())
                .collect::<Vec<_>>()
                .join("\n")
        })
    }

    pub fn break_group(&mut self) {
        self.group = None;
    }

    pub fn set_selections(&mut self, selections: Vec<Selection>) {
        self.replace_selections(selections);
        self.group = None;
        self.goal_columns.clear();
    }

    fn replace_selections(&mut self, selections: Vec<Selection>) {
        self.selections = merge_selections(selections);
        self.has_selection = self
            .selections
            .iter()
            .any(|selection| selection.anchor != selection.head);
    }

    pub fn move_cursor(&mut self, direction: Direction, extend: bool, wrap: Option<usize>) {
        let vertical = matches!(direction, Direction::Up | Direction::Down);
        if vertical && (self.goal_columns.len() != self.selections.len() || self.goal_wrap != wrap)
        {
            self.goal_columns = self
                .selections
                .iter()
                .map(|selection| match wrap {
                    Some(width) => {
                        LineLayout::new(self, self.text.char_to_line(selection.head), Some(width))
                            .locate(selection.head)
                            .1
                    }
                    None => self.cell_column(selection.head),
                })
                .collect();
            self.goal_wrap = wrap;
        }
        let selections: Vec<_> = self
            .selections
            .iter()
            .enumerate()
            .map(|(index, selection)| {
                let goal = vertical.then(|| self.goal_columns[index]);
                let head = match (wrap, goal) {
                    (Some(width), Some(goal)) => {
                        self.wrap_destination(selection.head, direction, goal, width)
                    }
                    _ => self.destination(selection.head, direction, goal),
                };
                Selection {
                    head,
                    anchor: if extend { selection.anchor } else { head },
                }
            })
            .collect();
        let count = selections.len();
        self.replace_selections(selections);
        self.group = None;
        if !vertical || self.selections.len() != count {
            self.goal_columns.clear();
        }
    }

    fn wrap_destination(
        &self,
        position: usize,
        direction: Direction,
        goal: usize,
        width: usize,
    ) -> usize {
        let line = self.text.char_to_line(position);
        let layout = LineLayout::new(self, line, Some(width));
        let (segment, _) = layout.locate(position);
        match direction {
            Direction::Up if segment > 0 => layout.at_column(segment - 1, goal),
            Direction::Down if segment + 1 < layout.segments.len() => {
                layout.at_column(segment + 1, goal)
            }
            Direction::Up if line > 0 => {
                let previous = LineLayout::new(self, line - 1, Some(width));
                previous.at_column(previous.segments.len() - 1, goal)
            }
            Direction::Down if line + 1 < self.text.len_lines() => {
                LineLayout::new(self, line + 1, Some(width)).at_column(0, goal)
            }
            _ => position,
        }
    }

    pub fn add_cursor(&mut self, direction: Direction) {
        let edge = match direction {
            Direction::Up => self.selections.iter().map(|selection| selection.head).min(),
            _ => self.selections.iter().map(|selection| selection.head).max(),
        }
        .unwrap_or_default();
        let destination = self.destination(edge, direction, Some(self.cell_column(edge)));
        self.add_cursor_at(destination);
    }

    pub fn add_cursor_at(&mut self, position: usize) {
        let mut selections = self.selections.clone();
        selections.push(Selection::cursor(position));
        self.set_selections(selections);
    }

    pub fn move_to_line(&mut self, line: usize) {
        let line = line.saturating_sub(1).min(self.text.len_lines() - 1);
        self.set_selections(vec![Selection::cursor(self.text.line_to_char(line))]);
    }

    pub fn cell_column(&self, position: usize) -> usize {
        let line = self.text.char_to_line(position);
        let start = self.text.line_to_char(line);
        let prefix = self.text.slice(start..position).to_string();
        prefix.graphemes(true).fold(0, |column, glyph| {
            column + cell_width(glyph, column, self.tab_width())
        })
    }

    pub fn tab_width(&self) -> usize {
        self.editing.indent.width
    }

    pub fn indentation(&self) -> Indentation {
        self.editing.indent
    }

    pub fn configure_editing(&mut self, options: EditingOptions) {
        self.editing = options.resolve(self.detected_indent);
        self.goal_columns.clear();
    }

    fn at_column(&self, line: usize, goal: usize) -> usize {
        let mut position = self.text.line_to_char(line);
        let text = self.text.line(line).to_string();
        let mut column = 0;
        for glyph in text.trim_end_matches(['\r', '\n']).graphemes(true) {
            let width = cell_width(glyph, column, self.tab_width());
            if column + width > goal {
                break;
            }
            column += width;
            position += glyph.chars().count();
        }
        position
    }

    fn destination(&self, position: usize, direction: Direction, goal: Option<usize>) -> usize {
        let line = self.text.char_to_line(position);
        match direction {
            Direction::Left => self.grapheme_step(position, false),
            Direction::Right => self.grapheme_step(position, true),
            Direction::LineStart => self.text.line_to_char(line),
            Direction::LineEnd => self.at_column(line, usize::MAX),
            Direction::Start => 0,
            Direction::End => self.text.len_chars(),
            Direction::Up if line > 0 => self.at_column(line - 1, goal.unwrap_or_default()),
            Direction::Down if line + 1 < self.text.len_lines() => {
                self.at_column(line + 1, goal.unwrap_or_default())
            }
            Direction::Up | Direction::Down => position,
        }
    }

    fn grapheme_step(&self, position: usize, forward: bool) -> usize {
        let mut line = self.text.char_to_line(position);
        if !forward && line > 0 && self.text.line_to_char(line) == position {
            line -= 1;
        }
        let text = self.text.line(line).to_string();
        let mut end = self.text.line_to_char(line);
        for glyph in text.graphemes(true) {
            let start = end;
            end += glyph.chars().count();
            if forward && end > position {
                return end;
            }
            if !forward && end >= position {
                return start;
            }
        }
        position
    }

    pub fn type_text(&mut self, text: &str, kind: Edit, undo_limit: usize) -> Option<ChangeSet> {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let normalized = if self.crlf {
            normalized.replace('\n', "\r\n")
        } else {
            normalized
        };
        let replacement = Replacement::from(normalized.as_str());
        let inserted = replacement.len_chars();
        self.edit(kind, undo_limit, |_, selection| {
            PlannedEdit::replace(selection.range(), replacement.clone(), inserted)
        })
    }

    pub fn type_character(&mut self, ch: char, undo_limit: usize) -> Option<ChangeSet> {
        let replacement = Replacement::from(ch.encode_utf8(&mut [0; 4]) as &str);
        self.edit(Edit::Typing, undo_limit, |buffer, selection| {
            buffer
                .pair_edit(ch, selection)
                .unwrap_or_else(|| PlannedEdit::replace(selection.range(), replacement.clone(), 1))
        })
    }

    fn pair_edit(&self, ch: char, selection: Selection) -> Option<PlannedEdit> {
        let pairs = self.editing.pairs.pairs();
        let range = selection.range();
        let next = self.text.get_char(range.end);
        if range.is_empty() {
            if pairs.contains(&(ch, ch)) && self.escaped_at(range.start) {
                return None;
            }
            if next == Some(ch) && pairs.iter().any(|&(_, close)| close == ch) {
                return Some(PlannedEdit::delete(range).select(Selection::cursor(1)));
            }
        }
        let &(_, close) = pairs.iter().find(|&&(open, _)| open == ch)?;
        if range.is_empty() {
            if next.is_some_and(|next| {
                !next.is_whitespace()
                    && !")]}>,.;:".contains(next)
                    && !pairs.iter().any(|&(_, close)| close == next)
            }) {
                return None;
            }
            return Some(
                PlannedEdit::insert(range, &format!("{ch}{close}")).select(Selection::cursor(1)),
            );
        }

        let mut text = Rope::from(self.text.slice(range.clone()));
        text.insert_char(0, ch);
        text.insert_char(text.len_chars(), close);
        let inserted = text.len_chars();
        let preserved = Selection {
            anchor: selection.anchor - range.start + 1,
            head: selection.head - range.start + 1,
        };
        Some(
            PlannedEdit::replace(range, Replacement::from(text.slice(..)), inserted)
                .select(preserved),
        )
    }

    fn escaped_at(&self, position: usize) -> bool {
        let mut chars = self.text.chars_at(position);
        let mut escaped = false;
        while chars.prev() == Some('\\') {
            escaped = !escaped;
        }
        escaped
    }

    pub fn enter(
        &mut self,
        undo_limit: usize,
        is_code: impl Fn(&Rope, usize) -> bool,
    ) -> Option<ChangeSet> {
        let newline = if self.crlf { "\r\n" } else { "\n" };
        self.edit(Edit::Command, undo_limit, |buffer, selection| {
            let range = selection.range();
            if !buffer.editing.auto_indent {
                return PlannedEdit::insert(range, newline);
            }
            let line = buffer.text.char_to_line(range.start);
            let start = buffer.text.line_to_char(line);
            let indent: String = buffer
                .text
                .slice(start..range.start)
                .chars()
                .take_while(|&char| is_indent(char))
                .collect();
            let mut text = format!("{newline}{indent}");
            let mut previous = buffer.text.chars_at(range.start);
            let mut position = range.start;
            while position > start {
                position -= 1;
                let ch = previous.prev().unwrap();
                if is_indent(ch) {
                    continue;
                }
                if let Some(close) = bracket_close(ch)
                    && is_code(&buffer.text, position)
                {
                    text.push_str(&buffer.editing.indent.unit());
                    if buffer.text.get_char(range.end) == Some(close) {
                        let inner = text.chars().count();
                        text.push_str(newline);
                        text.push_str(&indent);
                        return PlannedEdit::insert(range, &text).select(Selection::cursor(inner));
                    }
                }
                break;
            }
            PlannedEdit::insert(range, &text)
        })
    }

    pub fn tab(&mut self, undo_limit: usize) -> Option<ChangeSet> {
        self.edit(Edit::Command, undo_limit, |buffer, selection| {
            let range = selection.range();
            if buffer.editing.indent.tabs {
                PlannedEdit::insert(range, "\t")
            } else {
                let width = buffer.tab_width();
                let spaces = width - buffer.cell_column(range.start) % width;
                PlannedEdit::insert(range, &" ".repeat(spaces))
            }
        })
    }

    pub fn indent_lines(&mut self, unindent: bool, undo_limit: usize) -> Option<ChangeSet> {
        let mut lines = BTreeSet::new();
        for selection in &self.selections {
            let range = selection.range();
            let first = self.text.char_to_line(range.start);
            let last_char = range.end - usize::from(!range.is_empty());
            let last = self.text.char_to_line(last_char);
            lines.extend(first..=last);
        }

        let indent = (!unindent).then(|| Replacement::from(self.editing.indent.unit().as_str()));
        let inserted = indent.as_ref().map_or(0, Replacement::len_chars);
        let width = self.tab_width();
        let mut plans = Vec::new();
        let mut positions = Vec::new();
        let mut offset = 0isize;
        for line in lines {
            let start = self.text.line_to_char(line);
            let plan = if let Some(indent) = &indent {
                PlannedEdit::replace(start..start, indent.clone(), inserted)
            } else {
                let line = self.text.line(line);
                let spaces = line.chars().take(width).take_while(|&ch| ch == ' ').count();
                let tab = spaces < width && line.get_char(spaces) == Some('\t');
                let removed = spaces + usize::from(tab);
                if removed == 0 {
                    continue;
                }
                PlannedEdit::delete(start..start + removed)
            };
            offset += plan.inserted as isize - plan.range.len() as isize;
            positions.push((plan.range.clone(), offset));
            plans.push((None, plan));
        }
        let map = |position: usize, cursor: bool| {
            let index = positions.partition_point(|(range, _)| {
                range.start < position || (cursor && range.start == position)
            });
            if index == 0 {
                position
            } else {
                let (range, offset) = &positions[index - 1];
                position.max(range.end).saturating_add_signed(*offset)
            }
        };
        let selections = self
            .selections
            .iter()
            .map(|selection| {
                // A selection ending at the start of a line keeps excluding that line.
                let cursor = selection.anchor == selection.head;
                Selection {
                    anchor: map(selection.anchor, cursor),
                    head: map(selection.head, cursor),
                }
            })
            .collect();
        self.apply_plans(Edit::Command, undo_limit, plans, selections)
    }

    pub fn delete(&mut self, backward: bool, undo_limit: usize) -> Option<ChangeSet> {
        let kind = if backward {
            Edit::Backspace
        } else {
            Edit::Command
        };
        self.edit(kind, undo_limit, |buffer, selection| {
            let range = selection.range();
            if !range.is_empty() {
                return PlannedEdit::delete(range);
            }
            let head = selection.head;
            let range = if backward {
                if let (Some(left), Some(right)) = (
                    head.checked_sub(1)
                        .and_then(|position| buffer.text.get_char(position)),
                    buffer.text.get_char(head),
                ) && buffer.editing.pairs.pairs().contains(&(left, right))
                    && (left != right || !buffer.escaped_at(head - 1))
                {
                    head - 1..head + 1
                } else {
                    buffer.grapheme_step(head, false)..head
                }
            } else {
                head..buffer.grapheme_step(head, true)
            };
            PlannedEdit::delete(range)
        })
    }

    pub fn cut_selection(&mut self, undo_limit: usize) -> Option<ChangeSet> {
        self.edit(Edit::Command, undo_limit, |_, selection| {
            PlannedEdit::delete(selection.range())
        })
    }

    pub fn replace_matches(
        &mut self,
        replacements: Vec<(Range<usize>, String)>,
        undo_limit: usize,
    ) -> Option<ChangeSet> {
        if replacements.is_empty() {
            return None;
        }
        let edits = replacements
            .into_iter()
            .enumerate()
            .map(|(index, (range, value))| {
                (
                    (index == 0).then_some(0),
                    PlannedEdit::insert(range, &value),
                )
            })
            .collect();
        self.apply_plans(Edit::Command, undo_limit, edits, vec![self.selections[0]])
    }

    fn edit(
        &mut self,
        kind: Edit,
        undo_limit: usize,
        plan: impl Fn(&Self, Selection) -> PlannedEdit,
    ) -> Option<ChangeSet> {
        let mut edits: Vec<_> = self
            .selections
            .iter()
            .enumerate()
            .map(|(index, &selection)| (Some(index), plan(self, selection)))
            .collect();
        edits.sort_by_key(|(_, edit)| (edit.range.start, edit.range.end));
        self.apply_plans(kind, undo_limit, edits, self.selections.clone())
    }

    fn apply_plans(
        &mut self,
        kind: Edit,
        undo_limit: usize,
        edits: Vec<(Option<usize>, PlannedEdit)>,
        mut selections: Vec<Selection>,
    ) -> Option<ChangeSet> {
        let mut offset = 0isize;
        let mut occupied_until = 0;
        let mut forward = Vec::new();
        let mut inverse = Vec::new();
        for (index, edit) in edits {
            let PlannedEdit {
                mut range,
                replacement,
                inserted,
                selection,
            } = edit;
            if range.start < occupied_until {
                // Paired Backspace may extend into another cursor's deletion.
                debug_assert_eq!(inserted, 0);
                range = occupied_until..range.end.max(occupied_until);
            }
            occupied_until = range.end;
            let start = range.start.saturating_add_signed(offset);
            if let Some(index) = index {
                selections[index] = Selection {
                    anchor: start + selection.anchor,
                    head: start + selection.head,
                };
            }
            offset += inserted as isize - range.len() as isize;
            if range.is_empty() && inserted == 0 {
                continue;
            }
            if undo_limit != 0 {
                inverse.push(TextEdit {
                    range: start..start + inserted,
                    replacement: Replacement::from(self.text.slice(range.clone())),
                });
            }
            forward.push(TextEdit { range, replacement });
        }
        if forward.is_empty() {
            if selections != self.selections {
                self.set_selections(selections);
            }
            return None;
        }
        let forward: EditBatch = Arc::from(forward);
        if undo_limit != 0 {
            self.record_history(
                kind,
                undo_limit,
                ReversibleBatch {
                    forward: Arc::clone(&forward),
                    inverse: Arc::from(inverse),
                },
            );
        }
        self.redo.clear();
        let before = self.text.clone();
        apply_batch(&mut self.text, &forward);
        self.revision = self.version + 1;
        self.replace_selections(
            selections
                .into_iter()
                .map(|selection| Selection {
                    anchor: self.snap_to_grapheme(selection.anchor),
                    head: self.snap_to_grapheme(selection.head),
                })
                .collect(),
        );
        self.goal_columns.clear();
        Some(self.finish_change(before, vec![forward]))
    }

    fn record_history(&mut self, kind: Edit, limit: usize, batch: ReversibleBatch) {
        let now = Instant::now();
        if self.group.is_some_and(|(previous, start)| {
            kind == previous && now.duration_since(start) < Duration::from_secs(1)
        }) && let Some(entry) = self.undo.back_mut()
        {
            entry.batches.push(batch);
            return;
        }
        let excess = self.undo.len().saturating_sub(limit - 1);
        self.undo.drain(..excess);
        self.undo.push_back(HistoryEntry {
            snapshot: self.snapshot(),
            batches: vec![batch],
        });
        self.group = (kind != Edit::Command).then_some((kind, now));
    }

    fn finish_change(&mut self, before: Rope, batches: Vec<EditBatch>) -> ChangeSet {
        let before_version = self.version;
        self.version += 1;
        self.diff.take();
        ChangeSet {
            before_version,
            after_version: self.version,
            before,
            batches,
        }
    }

    pub fn trim_history(&mut self, limit: usize) {
        let excess = self.undo.len().saturating_sub(limit);
        self.undo.drain(..excess);
        let redo_limit = limit - self.undo.len();
        let excess = self.redo.len().saturating_sub(redo_limit);
        self.redo.drain(..excess);
        self.break_group();
    }

    fn snap_to_grapheme(&self, position: usize) -> usize {
        let line = self.text.char_to_line(position);
        let line_start = self.text.line_to_char(line);
        let text = self.text.line(line).to_string();
        let mut boundary = line_start;
        for glyph in text.graphemes(true) {
            if boundary >= position {
                break;
            }
            boundary += glyph.chars().count();
        }
        boundary
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            selections: self.selections.clone(),
            revision: self.revision,
        }
    }

    pub fn history(&mut self, redo: bool) -> Option<ChangeSet> {
        let entry = if redo {
            self.redo.pop_back()
        } else {
            self.undo.pop_back()
        }?;
        let HistoryEntry { snapshot, batches } = entry;
        let changes = if redo {
            batches
                .iter()
                .map(|batch| Arc::clone(&batch.forward))
                .collect()
        } else {
            batches
                .iter()
                .rev()
                .map(|batch| Arc::clone(&batch.inverse))
                .collect()
        };
        let before = self.text.clone();
        let current = HistoryEntry {
            snapshot: self.snapshot(),
            batches,
        };
        if redo {
            self.undo.push_back(current);
        } else {
            self.redo.push_back(current);
        }
        self.text = snapshot.text;
        self.revision = snapshot.revision;
        self.set_selections(snapshot.selections);
        Some(self.finish_change(before, changes))
    }
}

pub fn cell_width(glyph: &str, column: usize, tab_width: usize) -> usize {
    match glyph {
        "\t" => tab_width - column % tab_width,
        _ if glyph.chars().any(char::is_control) => 1,
        _ => glyph.width().max(1),
    }
}

fn merge_selections(selections: Vec<Selection>) -> Vec<Selection> {
    let mut ordered: Vec<_> = selections.into_iter().enumerate().collect();
    ordered.sort_by_key(|(_, selection)| (selection.range().start, selection.range().end));
    let mut merged: Vec<(usize, Selection)> = Vec::new();
    for (index, selection) in ordered {
        let right = selection.range();
        if let Some((previous_index, previous)) = merged.last_mut() {
            let left = previous.range();
            if right.start < left.end
                || (right.start == left.end && (left.is_empty() || right.is_empty()))
            {
                let end = left.end.max(right.end);
                let direction = if index < *previous_index {
                    selection
                } else {
                    *previous
                };
                *previous_index = (*previous_index).min(index);
                *previous = if direction.anchor <= direction.head {
                    Selection {
                        anchor: left.start,
                        head: end,
                    }
                } else {
                    Selection {
                        anchor: end,
                        head: left.start,
                    }
                };
                continue;
            }
        }
        merged.push((index, selection));
    }
    merged.sort_by_key(|(index, _)| *index);
    merged.into_iter().map(|(_, selection)| selection).collect()
}

fn read_file(path: &Path) -> io::Result<Option<Rope>> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Rope::from_reader(fs::File::open(path)?).map(Some),
        Ok(_) => Err(io::Error::other("Expected a regular file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn is_indent(ch: char) -> bool {
    matches!(ch, ' ' | '\t')
}

fn bracket_close(ch: char) -> Option<char> {
    match ch {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        _ => None,
    }
}

fn detect_indent(text: &Rope) -> Indentation {
    let mut tabs = 0;
    let mut widths = [0; 9];
    let mut previous: usize = 0;
    for line in text.lines().take(500) {
        let mut chars = line.chars().peekable();
        if chars.peek() == Some(&'\t') {
            tabs += 1;
            previous = 0;
            continue;
        }
        let mut spaces: usize = 0;
        while chars.next_if_eq(&' ').is_some() {
            spaces += 1;
        }
        if !chars.any(|ch| !ch.is_whitespace()) {
            continue;
        }
        let difference = previous.abs_diff(spaces);
        if (2..widths.len()).contains(&difference) {
            widths[difference] += 1;
        }
        previous = spaces;
    }
    let (width, score) = (2..widths.len())
        .map(|width| (width, widths[width]))
        .max_by_key(|&(width, score)| (score, std::cmp::Reverse(width)))
        .unwrap_or((4, 0));
    if tabs > score {
        Indentation {
            tabs: true,
            width: 4,
        }
    } else {
        Indentation {
            tabs: false,
            width: if score == 0 { 4 } else { width },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replay(change: &ChangeSet) -> Rope {
        let mut text = change.before.clone();
        for batch in &change.batches {
            apply_batch(&mut text, batch);
        }
        text
    }

    #[test]
    fn pairs_wrap_selections_and_skip_existing_closers_without_an_edit() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("one\n", Edit::Command, 0);
        buffer.set_selections(vec![Selection { anchor: 3, head: 0 }, Selection::cursor(4)]);
        let edit = buffer.type_character('"', 10).unwrap();
        assert_eq!(replay(&edit), buffer.text);
        assert_eq!(buffer.text.to_string(), "\"one\"\n\"\"");
        assert_eq!(
            buffer.selections(),
            [Selection { anchor: 4, head: 1 }, Selection::cursor(7)]
        );

        buffer.set_selections(vec![Selection::cursor(7)]);
        let version = buffer.version();
        assert!(buffer.type_character('"', 10).is_none());
        assert_eq!(buffer.version(), version);
        assert_eq!(buffer.selections(), [Selection::cursor(8)]);
    }

    #[test]
    fn paired_backspace_coalesces_overlapping_multicursor_deletions() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("()!", Edit::Command, 0);
        buffer.set_selections(vec![Selection::cursor(1), Selection::cursor(2)]);
        let edit = buffer.delete(true, 10).unwrap();
        assert_eq!(replay(&edit), buffer.text);
        assert_eq!(buffer.text.to_string(), "!");
        let undo = buffer.history(false).unwrap();
        assert_eq!(replay(&undo), buffer.text);
        assert_eq!(
            buffer.selections(),
            [Selection::cursor(1), Selection::cursor(2)]
        );
    }

    #[test]
    fn enter_splits_pairs_with_the_configured_indentation_and_crlf() {
        use crate::editing::IndentStyle;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.go");
        fs::write(&path, "fn {\r\n  }\r\n").unwrap();
        let mut buffer = Buffer::new(Some(path)).unwrap();
        buffer.configure_editing(EditingOptions {
            indent_style: Some(IndentStyle::Tabs),
            tab_size: Some(8.try_into().unwrap()),
            ..EditingOptions::default()
        });
        buffer.set_selections(vec![Selection::cursor(4)]);
        buffer.type_character('[', 10);
        let edit = buffer.enter(10, |_, _| true).unwrap();
        assert_eq!(replay(&edit), buffer.text);
        assert_eq!(buffer.text.to_string(), "fn {[\r\n\t\r\n]\r\n  }\r\n");
        assert_eq!(buffer.selections(), [Selection::cursor(8)]);
        assert_eq!(buffer.tab_width(), 8);
    }

    #[test]
    fn indent_keeps_reverse_selection_and_excludes_the_following_crlf_line() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("lines.txt");
        let original = "가\r\nb\r\nskip\r\n";
        fs::write(&path, original).unwrap();
        let mut buffer = Buffer::new(Some(path)).unwrap();
        buffer.set_selections(vec![Selection { anchor: 6, head: 0 }]);

        let change = buffer.indent_lines(false, 10).unwrap();
        assert_eq!(change.batches[0].len(), 2);
        assert_eq!(replay(&change), buffer.text);
        assert_eq!(buffer.text.to_string(), "    가\r\n    b\r\nskip\r\n");
        assert_eq!(
            buffer.selections(),
            [Selection {
                anchor: 14,
                head: 0
            }]
        );
        buffer.history(false).unwrap();
        assert_eq!(buffer.text.to_string(), original);
        assert_eq!(buffer.selections(), [Selection { anchor: 6, head: 0 }]);
        buffer.history(true).unwrap();
        buffer.indent_lines(true, 10).unwrap();
        assert_eq!(buffer.text.to_string(), original);
    }

    #[test]
    fn line_edits_deduplicate_cursors_and_unindent_mixed_whitespace_by_one_stop() {
        use crate::editing::IndentStyle;
        let mut buffer = Buffer::new(None).unwrap();
        buffer.configure_editing(EditingOptions {
            indent_style: Some(IndentStyle::Tabs),
            ..EditingOptions::default()
        });
        buffer.type_text("  \talpha\n    \tbeta\n", Edit::Command, 0);
        buffer.set_selections(vec![
            Selection::cursor(4),
            Selection::cursor(6),
            Selection::cursor(15),
        ]);

        let change = buffer.indent_lines(false, 10).unwrap();
        assert_eq!(change.batches[0].len(), 2);
        assert_eq!(buffer.text.to_string(), "\t  \talpha\n\t    \tbeta\n");
        buffer.history(false).unwrap();
        let change = buffer.indent_lines(true, 10).unwrap();
        assert_eq!(change.batches[0].len(), 2);
        assert_eq!(buffer.text.to_string(), "alpha\n\tbeta\n");
        assert_eq!(
            buffer.selections(),
            [
                Selection::cursor(1),
                Selection::cursor(3),
                Selection::cursor(8)
            ]
        );
    }

    #[test]
    fn multicursor_changes_can_be_replayed_in_both_directions() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("한 foo foo", Edit::Command, 0);
        buffer.set_selections(vec![
            Selection { anchor: 2, head: 5 },
            Selection { anchor: 6, head: 9 },
        ]);

        let edit = buffer.type_text("x", Edit::Command, 10).unwrap();
        assert_eq!(
            edit.batches[0]
                .iter()
                .map(|edit| edit.range.clone())
                .collect::<Vec<_>>(),
            [2..5, 6..9]
        );
        assert_eq!(replay(&edit), buffer.text);
        assert_eq!(buffer.text.to_string(), "한 x x");

        let undo = buffer.history(false).unwrap();
        assert_eq!(undo.before_version, edit.after_version);
        assert_eq!(
            undo.batches[0]
                .iter()
                .map(|edit| edit.range.clone())
                .collect::<Vec<_>>(),
            [2..3, 4..5]
        );
        assert_eq!(replay(&undo), buffer.text);
        assert_eq!(buffer.text.to_string(), "한 foo foo");

        let redo = buffer.history(true).unwrap();
        assert_eq!(redo.before_version, undo.after_version);
        assert_eq!(redo.after_version, redo.before_version + 1);
        assert_eq!(replay(&redo), buffer.text);
        assert_eq!(buffer.text.to_string(), "한 x x");
    }

    #[test]
    fn undo_replays_grouped_edits_backwards_and_redo_replays_them_forwards() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("한", Edit::Typing, 10);
        buffer.type_text("b", Edit::Typing, 10);

        let undo = buffer.history(false).unwrap();
        assert_eq!(undo.batches.len(), 2);
        assert_eq!(undo.batches[0][0].range, 1..2);
        assert_eq!(undo.batches[1][0].range, 0..1);
        assert_eq!(replay(&undo), buffer.text);
        assert_eq!(buffer.text.len_chars(), 0);

        let redo = buffer.history(true).unwrap();
        assert_eq!(redo.batches[0][0].range, 0..0);
        assert_eq!(redo.batches[1][0].range, 1..1);
        assert_eq!(replay(&redo), buffer.text);
        assert_eq!(buffer.text.to_string(), "한b");
    }

    #[test]
    fn undo_replays_adjacent_deletions_in_the_original_order() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("abcdef", Edit::Command, 0);
        buffer.set_selections(vec![
            Selection { anchor: 1, head: 3 },
            Selection { anchor: 3, head: 5 },
        ]);

        let cut = buffer.cut_selection(10).unwrap();
        assert_eq!(replay(&cut), buffer.text);
        assert_eq!(buffer.text.to_string(), "af");
        let undo = buffer.history(false).unwrap();
        assert_eq!(undo.batches[0][0].range, 1..1);
        assert_eq!(undo.batches[0][1].range, 1..1);
        assert_eq!(replay(&undo), buffer.text);
        assert_eq!(buffer.text.to_string(), "abcdef");
    }

    #[test]
    fn history_limit_keeps_recent_undo_groups_and_nearby_redo() {
        let mut buffer = Buffer::new(None).unwrap();
        for text in ["a", "b", "c", "d"] {
            buffer.type_text(text, Edit::Command, 3);
        }
        for _ in 0..4 {
            buffer.history(false);
        }
        assert_eq!(buffer.text.to_string(), "a");

        buffer.trim_history(1);
        buffer.history(true);
        buffer.history(true);
        assert_eq!(buffer.text.to_string(), "ab");

        buffer.trim_history(0);
        buffer.type_text("e", Edit::Typing, 0);
        buffer.history(false);
        assert_eq!(buffer.text.to_string(), "abe");
    }

    #[test]
    fn cut_uses_the_nonempty_ranges_and_undo_restores_all_selections() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("abc\ndef\nghi", Edit::Command, 1000);
        let selections = vec![
            Selection::cursor(0),
            Selection { anchor: 7, head: 4 },
            Selection { anchor: 8, head: 9 },
        ];
        buffer.set_selections(selections.clone());

        assert_eq!(buffer.selected_text().as_deref(), Some("def\ng"));
        buffer.cut_selection(1000);
        assert_eq!(buffer.text.to_string(), "abc\n\nhi");
        assert_eq!(
            buffer.selections,
            vec![
                Selection::cursor(0),
                Selection::cursor(4),
                Selection::cursor(5)
            ]
        );

        buffer.history(false);
        assert_eq!(buffer.text.to_string(), "abc\ndef\nghi");
        assert_eq!(buffer.selections, selections);
    }

    #[test]
    fn save_preserves_external_changes_until_explicit_overwrite() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("file.txt");
        fs::write(&path, "first\r\nsecond").unwrap();
        let mut buffer = Buffer::new(Some(path.clone())).unwrap();
        buffer.type_text("new\n", Edit::Command, 1000);
        fs::write(&path, "external").unwrap();

        assert!(buffer.disk_changed().unwrap());
        assert!(buffer.save(path.clone(), false).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "external");
        assert!(buffer.dirty());

        buffer.save(path.clone(), true).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "new\r\nfirst\r\nsecond");
        assert!(!buffer.disk_changed().unwrap());
        assert!(!buffer.dirty());
    }
}
