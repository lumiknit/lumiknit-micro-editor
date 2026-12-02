use crate::{
    edit::{ChangeSet, EditBatch, Replacement, TextEdit, apply_batch},
    editing::{Editing, EditingOptions, Indentation},
    text::LineLayout,
    textobject,
    textutil::{
        LineBreak, ceil_grapheme_boundary, column_at, display_width, each_line_break, is_indent,
        line_content_end, line_content_len, next_grapheme_boundary, offset_at_column,
        prev_grapheme_boundary, splits_crlf, subword_left, subword_right, with_line_breaks,
        word_left, word_range, word_right,
    },
};
use encoding_rs::{Encoding, UTF_8};
use ropey::{Rope, RopeSlice};
use std::{
    cell::Cell,
    collections::{BTreeSet, VecDeque},
    fs,
    io::{self, Read, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

pub mod encoding;
pub use encoding::TextEncoding;
use encoding::{decode, encode, has_utf16_bom, is_utf8, is_utf16};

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

    pub fn ranges(selections: &[Self]) -> Vec<Range<usize>> {
        let mut ranges: Vec<_> = selections
            .iter()
            .copied()
            .map(Self::range)
            .filter(|range| !range.is_empty())
            .collect();
        ranges.sort_unstable_by_key(|range| range.start);
        ranges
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
    /// Start of the first non-blank character, or column 0 when already there.
    SmartLineStart,
    WordLeft,
    WordRight,
    SubwordLeft,
    SubwordRight,
}

/// A read-only built-in text buffer, such as a guide or a command report.
struct Report {
    title: String,
    /// Virtual file name, such as `guide.md`. It is only used to pick a language. It
    /// is never a real path, so nothing is read, saved, or sent to a language server.
    file_name: String,
}

pub struct Buffer {
    text: Rope,
    selections: Vec<Selection>,
    pub path: Option<PathBuf>,
    report: Option<Report>,
    saved: Option<Rope>,
    saved_revision: usize,
    revision: usize,
    version: usize,
    /// Size and modification time of the file when it was last read or saved.
    stamp: Option<DiskStamp>,
    /// Encoding the file is read and saved in. UTF-8 unless the user chose another.
    encoding: TextEncoding,
    crlf: bool,
    detected_indent: Indentation,
    editing: Editing,
    undo: VecDeque<HistoryEntry>,
    redo: VecDeque<HistoryEntry>,
    group: Option<(Edit, Instant)>,
    goal_columns: Vec<usize>,
    goal_wrap: Option<usize>,
    /// Last `bracket_pair` result, keyed by (version, primary head, scan limit).
    bracket_cache: Cell<BracketCache>,
}

/// (version, primary head, scan limit) and the pair found for them.
type BracketCache = Option<((usize, usize, usize), Option<(usize, usize)>)>;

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
        let inserted = text.chars().count();
        Self::replace(range, Replacement::with_len(text, inserted), inserted)
    }

    fn delete(range: Range<usize>) -> Self {
        Self::replace(range, Replacement::Empty, 0)
    }

    fn select(self, selection: Selection) -> Self {
        Self { selection, ..self }
    }
}

impl Buffer {
    /// Opens `path` as UTF-8. A file that is not valid UTF-8 fails with [`is_not_utf8`], and the
    /// caller can then ask for an encoding and use [`Buffer::load`].
    pub fn new(path: Option<PathBuf>) -> io::Result<Self> {
        Self::load(path, UTF_8)
    }

    /// Opens `path` as text in `codec`. A missing file gives an empty UTF-8 buffer.
    pub fn load(path: Option<PathBuf>, codec: &'static Encoding) -> io::Result<Self> {
        let loaded = path
            .as_deref()
            .map(|path| read_file(path, codec))
            .transpose()?
            .flatten();
        let (text, encoding, saved) = match loaded {
            Some((text, encoding)) => (text.clone(), encoding, Some(text)),
            None => (Rope::new(), TextEncoding::utf8(), None),
        };
        let mut buffer = Self::from_text(path, text, saved);
        buffer.encoding = encoding;
        Ok(buffer)
    }

    fn from_text(path: Option<PathBuf>, text: Rope, saved: Option<Rope>) -> Self {
        // The first real line break decides; a lone CR is content for this check.
        let mut crlf = false;
        each_line_break(text.chars(), |kind| match kind {
            LineBreak::LoneCr => true,
            LineBreak::Crlf | LineBreak::Lf => {
                crlf = kind == LineBreak::Crlf;
                false
            }
        });
        let indent = detect_indent(&text);
        let stamp = path.as_deref().and_then(disk_stamp);
        Self {
            text,
            path,
            report: None,
            saved,
            saved_revision: 0,
            revision: 0,
            version: 0,
            stamp,
            encoding: TextEncoding::utf8(),
            crlf,
            detected_indent: indent,
            editing: EditingOptions::default().resolve(indent),
            selections: vec![Selection::cursor(0)],
            undo: VecDeque::new(),
            redo: VecDeque::new(),
            group: None,
            goal_columns: Vec::new(),
            goal_wrap: None,
            bracket_cache: Cell::new(None),
        }
    }

    pub fn title(&self) -> String {
        if let Some(report) = &self.report {
            return format!("[{}]", report.title);
        }
        self.path
            .as_ref()
            .map_or_else(|| "[scratch]".into(), |path| path.display().to_string())
    }

    /// The name shown in the terminal title: the file name without its folders, or the same
    /// text as `title` for a buffer without a path.
    pub fn short_title(&self) -> String {
        match (&self.report, &self.path) {
            (None, Some(path)) => path
                .file_name()
                .map_or_else(|| self.title(), |name| name.to_string_lossy().into_owned()),
            _ => self.title(),
        }
    }

    /// Path used to detect the language. A report uses its virtual file name.
    pub fn language_path(&self) -> Option<&Path> {
        match &self.report {
            Some(report) => Some(Path::new(&report.file_name)),
            None => self.path.as_deref(),
        }
    }

    /// An unnamed buffer holding `text`, such as stdin. It starts dirty, so quitting asks
    /// before the text is discarded. Line endings are kept as they are.
    pub fn from_input(text: &str) -> Self {
        let mut buffer = Self::from_text(None, Rope::from_str(text), None);
        buffer.revision = 1;
        buffer
    }

    pub fn report(title: String, file_name: String, text: String) -> Self {
        let text = Rope::from_str(&text);
        let mut buffer = Self::from_text(None, text.clone(), Some(text));
        buffer.report = Some(Report { title, file_name });
        buffer
    }

    pub fn is_report(&self) -> bool {
        self.report.is_some()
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

    /// Keeps replies for the previous buffer text stale after reloading this document.
    pub fn advance_version_from(&mut self, previous: &Self) {
        self.version = previous.version + 1;
    }

    /// The text as last read or saved. `None` for an unnamed buffer that was never saved.
    pub fn saved_text(&self) -> Option<&Rope> {
        self.saved.as_ref()
    }

    pub fn saved_snapshot(&self) -> Self {
        let mut snapshot = Self::from_text(
            self.path.clone(),
            self.saved.clone().unwrap_or_default(),
            self.saved.clone(),
        );
        snapshot.editing = self.editing.clone();
        snapshot.encoding = self.encoding;
        snapshot
    }

    /// The encoding the file is read and saved in.
    pub fn encoding(&self) -> TextEncoding {
        self.encoding
    }

    /// Whether the text can be saved in `encoding`. Otherwise a save fails.
    #[cfg(test)]
    pub fn can_encode(&self, encoding: TextEncoding) -> bool {
        encode(&self.text.to_string(), encoding).is_some()
    }

    /// Whether the file on disk still matches the last read or save, by size and modification
    /// time. Unnamed buffers are always unchanged.
    pub fn disk_state(&self) -> DiskState {
        let Some(path) = &self.path else {
            return DiskState::Unchanged;
        };
        match fs::metadata(path) {
            Ok(metadata) if Some(DiskStamp::of(&metadata)) == self.stamp => DiskState::Unchanged,
            Ok(_) => DiskState::Changed,
            Err(error) if error.kind() == io::ErrorKind::NotFound && self.stamp.is_some() => {
                DiskState::Deleted
            }
            Err(_) => DiskState::Unchanged,
        }
    }

    /// Reads `path` again in `codec`, such as to reopen it with another encoding.
    pub fn reload(path: &Path, codec: &'static Encoding) -> io::Result<Self> {
        let (text, encoding) = read_file(path, codec)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "File no longer exists"))?;
        let mut buffer = Self::from_text(Some(path.to_owned()), text.clone(), Some(text));
        buffer.encoding = encoding;
        Ok(buffer)
    }

    /// Takes `fresh`, a buffer just read from the same file in the same encoding, as the new
    /// state of this buffer. The part of the text that differs becomes one undoable edit, so
    /// undo goes back to the old text, which is dirty. Selections move with the text. The
    /// stamp and saved text become those of `fresh`, so the buffer is clean. Returns the
    /// change, or `None` when the texts were already equal.
    pub fn adopt_disk_text(&mut self, fresh: Buffer, undo_limit: usize) -> Option<ChangeSet> {
        let Buffer {
            text,
            saved,
            stamp,
            crlf,
            detected_indent,
            ..
        } = fresh;
        let change = if self.text == text {
            None
        } else {
            let (start, old_end, new_end) = changed_span(&self.text, &text);
            let inserted = text.slice(start..new_end).to_string();
            self.apply_format_edits(vec![(start..old_end, inserted)], undo_limit)
        };
        self.saved = saved;
        self.stamp = stamp;
        self.saved_revision = self.revision;
        self.crlf = crlf;
        self.detected_indent = detected_indent;
        self.group = None;
        change
    }

    #[cfg(test)]
    fn disk_changed(&self) -> io::Result<bool> {
        match &self.path {
            Some(path) => Ok(self.read_saved_form(path)? != self.saved),
            None => Ok(false),
        }
    }

    /// The file's text decoded with the buffer's encoding. `None` when it is missing.
    fn read_saved_form(&self, path: &Path) -> io::Result<Option<Rope>> {
        Ok(read_file(path, self.encoding.codec)?.map(|(text, _)| text))
    }

    /// Whether the file at `path` still holds what the buffer was read or saved from. For
    /// another path, the file must be missing. The file is read only when its stamp differs.
    fn disk_matches(&self, path: &Path) -> io::Result<bool> {
        let (expected_stamp, expected) = if self.path.as_deref() == Some(path) {
            (self.stamp, self.saved.as_ref())
        } else {
            (None, None)
        };
        if disk_stamp(path) == expected_stamp {
            return Ok(true);
        }
        Ok(self.read_saved_form(path)?.as_ref() == expected)
    }

    /// Saves in the buffer's encoding. See `save_as` for `atomic`.
    #[cfg(test)]
    pub fn save(&mut self, path: PathBuf, force: bool, atomic: bool) -> io::Result<()> {
        self.save_as(path, force, self.encoding, atomic)
    }

    /// Saves to `path` in `encoding`. The buffer keeps `encoding` only when the save succeeds.
    /// Characters that `encoding` cannot represent fail the save, and nothing is written.
    /// With `atomic`, an existing file is replaced by a rename when that is safe. Otherwise,
    /// and always when `atomic` is false, the resolved target is rewritten in place.
    pub fn save_as(
        &mut self,
        path: PathBuf,
        force: bool,
        encoding: TextEncoding,
        atomic: bool,
    ) -> io::Result<()> {
        if !force && !self.disk_matches(&path)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "File exists or changed on disk. Use Reload Buffer or Overwrite File.",
            ));
        }
        let target = resolve_link(&path)?;
        let parent = target
            .parent()
            .ok_or_else(|| io::Error::other("Missing parent directory"))?;
        if !parent.is_dir() {
            // Folders are not created on save, so a typo in a new path stays visible.
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Folder does not exist: {}", parent.display()),
            ));
        }
        let bytes = encode(&self.text.to_string(), encoding).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Some characters cannot be saved as {}", encoding.name()),
            )
        })?;
        write_file(&target, &bytes, force, atomic)?;
        self.stamp = disk_stamp(&path);
        self.path = Some(path);
        self.saved = Some(self.text.clone());
        self.saved_revision = self.revision;
        self.group = None;
        self.encoding = encoding;
        Ok(())
    }

    pub fn has_selection(&self) -> bool {
        self.selections
            .iter()
            .any(|selection| selection.anchor != selection.head)
    }

    pub fn selections(&self) -> &[Selection] {
        &self.selections
    }

    pub fn selected_text(&self) -> Option<String> {
        let ranges = Selection::ranges(self.selections());
        (!ranges.is_empty()).then(|| {
            ranges
                .into_iter()
                .map(|range| self.text.slice(range).to_string())
                .collect::<Vec<_>>()
                .join(self.eol())
        })
    }

    /// The text of each non-empty selection in position order, when there are several.
    pub fn selected_pieces(&self) -> Option<Vec<String>> {
        let ranges = Selection::ranges(&self.selections);
        (ranges.len() > 1).then(|| {
            ranges
                .into_iter()
                .map(|range| self.text.slice(range).to_string())
                .collect()
        })
    }

    /// Replaces each selection with its own piece. The pieces go to the selections in position
    /// order, and a cursor receives its piece as an insertion. One undo step. `pieces` must
    /// have one entry per selection.
    pub fn insert_pieces(&mut self, pieces: &[String], undo_limit: usize) -> Option<ChangeSet> {
        let mut order: Vec<usize> = (0..self.selections.len()).collect();
        order.sort_by_key(|&index| self.selections[index].range().start);
        let edits: Vec<(Option<usize>, PlannedEdit)> = order
            .into_iter()
            .zip(pieces)
            .map(|(index, piece)| {
                let text = self.normalize_newlines(piece);
                (
                    Some(index),
                    PlannedEdit::insert(self.selections[index].range(), &text),
                )
            })
            .collect();
        self.apply_plans(Edit::Command, undo_limit, edits, self.selections.clone())
    }

    pub fn clipboard_text(&self) -> Option<String> {
        if self.has_selection() {
            return self.selected_text();
        }
        let mut lines: Vec<_> = self
            .selections
            .iter()
            .map(|selection| self.text.char_to_line(selection.head))
            .collect();
        lines.sort_unstable();
        lines.dedup();
        let mut text = String::new();
        for line in lines {
            for chunk in self.text.line(line).chunks() {
                text.push_str(chunk);
            }
        }
        (!text.is_empty()).then_some(text)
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
                        let line = self.text.char_to_line(selection.head);
                        LineLayout::new(self.text.line(line), Some(width), self.tab_width())
                            .locate(selection.head - self.text.line_to_char(line))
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
        let layout = LineLayout::new(self.text.line(line), Some(width), self.tab_width());
        let start = self.text.line_to_char(line);
        let (segment, _) = layout.locate(position - start);
        match direction {
            Direction::Up if segment > 0 => start + layout.at_column(segment - 1, goal),
            Direction::Down if segment + 1 < layout.segments.len() => {
                start + layout.at_column(segment + 1, goal)
            }
            Direction::Up if line > 0 => {
                let previous =
                    LineLayout::new(self.text.line(line - 1), Some(width), self.tab_width());
                self.text.line_to_char(line - 1)
                    + previous.at_column(previous.segments.len() - 1, goal)
            }
            Direction::Down if line + 1 < self.text.len_lines() => {
                self.text.line_to_char(line + 1)
                    + LineLayout::new(self.text.line(line + 1), Some(width), self.tab_width())
                        .at_column(0, goal)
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

    /// Moves the cursor to a 1-based line and column. The column is clamped to the line.
    pub fn move_to_position(&mut self, line: usize, column: usize) {
        let line = line.saturating_sub(1).min(self.text.len_lines() - 1);
        let content = line_content_len(self.text.line(line));
        let offset = column.saturating_sub(1).min(content);
        let position = self.text.line_to_char(line) + offset;
        self.set_selections(vec![Selection::cursor(position)]);
    }

    pub fn cell_column(&self, position: usize) -> usize {
        let line = self.text.char_to_line(position);
        let start = self.text.line_to_char(line);
        column_at(self.text.line(line), self.tab_width(), position - start)
    }

    pub fn tab_width(&self) -> usize {
        self.editing.indent.width
    }

    pub fn indentation(&self) -> Indentation {
        self.editing.indent
    }

    /// The indentation found in the text when the file was loaded.
    pub fn detected_indentation(&self) -> Indentation {
        self.detected_indent
    }

    /// Whether the file uses CRLF line breaks.
    pub fn crlf(&self) -> bool {
        self.crlf
    }

    pub fn configure_editing(&mut self, options: EditingOptions) {
        self.editing = options.resolve(self.detected_indent);
        self.goal_columns.clear();
    }

    fn at_column(&self, line: usize, goal: usize) -> usize {
        let text = self.text.line(line);
        let content = text.slice(..line_content_len(text));
        self.text.line_to_char(line) + offset_at_column(content, self.tab_width(), goal)
    }

    fn destination(&self, position: usize, direction: Direction, goal: Option<usize>) -> usize {
        let line = self.text.char_to_line(position);
        match direction {
            Direction::Left => self.grapheme_step(position, false),
            Direction::Right => self.grapheme_step(position, true),
            Direction::LineStart => self.text.line_to_char(line),
            Direction::LineEnd => line_content_end(&self.text, line),
            Direction::Start => 0,
            Direction::End => self.text.len_chars(),
            Direction::SmartLineStart => {
                let start = self.text.line_to_char(line);
                let content = self
                    .text
                    .line(line)
                    .slice(..line_content_len(self.text.line(line)));
                let first = start
                    + content
                        .chars()
                        .take_while(|&ch| ch == ' ' || ch == '\t')
                        .count();
                if position == first { start } else { first }
            }
            Direction::WordLeft => word_left(&self.text, position),
            Direction::WordRight => word_right(&self.text, position),
            Direction::SubwordLeft => subword_left(&self.text, position),
            Direction::SubwordRight => subword_right(&self.text, position),
            Direction::Up if line > 0 => self.at_column(line - 1, goal.unwrap_or_default()),
            Direction::Down if line + 1 < self.text.len_lines() => {
                self.at_column(line + 1, goal.unwrap_or_default())
            }
            Direction::Up | Direction::Down => position,
        }
    }

    /// Moves one grapheme. Line terminators are graphemes too, so this crosses line breaks.
    fn grapheme_step(&self, position: usize, forward: bool) -> usize {
        let text = self.text.slice(..);
        if forward {
            next_grapheme_boundary(text, position)
        } else {
            prev_grapheme_boundary(text, position)
        }
    }

    pub fn type_text(&mut self, text: &str, kind: Edit, undo_limit: usize) -> Option<ChangeSet> {
        let normalized = self.normalize_newlines(text);
        let inserted = normalized.chars().count();
        let replacement = Replacement::with_len(&normalized, inserted);
        self.edit(kind, undo_limit, |_, selection| {
            PlannedEdit::replace(selection.range(), replacement.clone(), inserted)
        })
    }

    /// The line terminator this buffer writes for new line breaks.
    fn eol(&self) -> &'static str {
        if self.crlf { "\r\n" } else { "\n" }
    }

    pub(crate) fn normalize_newlines(&self, text: &str) -> String {
        with_line_breaks(text, self.eol())
    }

    pub fn type_character(&mut self, ch: char, undo_limit: usize) -> Option<ChangeSet> {
        let replacement = Replacement::with_len(ch.encode_utf8(&mut [0; 4]), 1);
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
        let newline = self.eol();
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
                let Some(ch) = previous.prev() else {
                    break;
                };
                if is_indent(ch) {
                    continue;
                }
                if let Some(close) = textobject::closer_of(ch)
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

    /// The lines the selections touch, in order. A selection ending at the start of a line
    /// does not touch that line.
    fn selected_lines(&self) -> BTreeSet<usize> {
        let mut lines = BTreeSet::new();
        for selection in &self.selections {
            let range = selection.range();
            let first = self.text.char_to_line(range.start);
            let last = self
                .text
                .char_to_line(range.end - usize::from(!range.is_empty()));
            lines.extend(first..=last);
        }
        lines
    }

    pub fn indent_lines(&mut self, unindent: bool, undo_limit: usize) -> Option<ChangeSet> {
        let lines = self.selected_lines();
        let unit = (!unindent).then(|| self.editing.indent.unit());
        let inserted = unit.as_ref().map_or(0, |unit| unit.chars().count());
        let indent = unit.map(|unit| Replacement::with_len(&unit, inserted));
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

    /// The language's line comment token and block delimiters, if any.
    pub fn comment_tokens(&self) -> (Option<&str>, Option<(&str, &str)>) {
        (
            self.editing.comment.as_deref(),
            self.editing
                .block_comment
                .as_ref()
                .map(|(open, close)| (open.as_str(), close.as_str())),
        )
    }

    /// Toggles comments on the lines of every selection, or on the cursor lines when nothing
    /// is selected. Blank lines are skipped. With a line token, the lines are uncommented
    /// when all of them already are, and otherwise commented at the smallest indent. Without
    /// one, each selection (or each cursor line's text) is wrapped in the block delimiters, or
    /// unwrapped when it already has them. The whole edit is one undo step.
    pub fn toggle_comment(&mut self, undo_limit: usize) -> Option<ChangeSet> {
        let (line_token, block) = self.comment_tokens();
        let line_token = line_token.map(str::to_owned);
        let block = block.map(|(open, close)| (open.to_owned(), close.to_owned()));
        match (line_token, block) {
            (Some(token), _) => self.toggle_line_comment(&token, undo_limit),
            (None, Some((open, close))) => self.toggle_block_comment(&open, &close, undo_limit),
            (None, None) => None,
        }
    }

    /// Lines touched by the selections, with the indent width of each non-blank line.
    fn text_lines_with_indent(&self) -> Vec<(usize, usize)> {
        self.selected_lines()
            .into_iter()
            .filter_map(|line| {
                let text = self.text.line(line);
                let len = line_content_len(text);
                let indent = text
                    .chars()
                    .take(len)
                    .take_while(|&ch| is_indent(ch))
                    .count();
                (indent < len).then_some((line, indent))
            })
            .collect()
    }

    fn toggle_line_comment(&mut self, token: &str, undo_limit: usize) -> Option<ChangeSet> {
        let token = token.trim_end();
        let targets = self.text_lines_with_indent();
        if targets.is_empty() {
            return None;
        }
        let text = &self.text;
        let rest_of = |line: usize, indent: usize| text.line(line).slice(indent..);
        let token_chars = token.chars().count();
        let all_commented = targets.iter().all(|&(line, indent)| {
            rest_of(line, indent)
                .chars()
                .take(token_chars)
                .eq(token.chars())
        });
        let mut edits = Vec::with_capacity(targets.len());
        if all_commented {
            for &(line, indent) in &targets {
                let start = text.line_to_char(line) + indent;
                let mut len = token_chars;
                if rest_of(line, indent).chars().nth(token_chars) == Some(' ') {
                    len += 1;
                }
                edits.push((start..start + len, String::new()));
            }
        } else {
            let column = targets.iter().map(|&(_, indent)| indent).min().unwrap_or(0);
            let insert = format!("{token} ");
            for &(line, _) in &targets {
                let start = text.line_to_char(line) + column;
                edits.push((start..start, insert.clone()));
            }
        }
        self.apply_format_edits(edits, undo_limit)
    }

    fn toggle_block_comment(
        &mut self,
        open: &str,
        close: &str,
        undo_limit: usize,
    ) -> Option<ChangeSet> {
        let (open, close) = (open.trim(), close.trim());
        let ranges: Vec<Range<usize>> = if self.has_selection() {
            Selection::ranges(&self.selections)
        } else {
            self.text_lines_with_indent()
                .into_iter()
                .map(|(line, indent)| {
                    let start = self.text.line_to_char(line);
                    let len = line_content_len(self.text.line(line));
                    start + indent..start + len
                })
                .collect()
        };
        let mut edits = Vec::with_capacity(ranges.len() * 2);
        for range in ranges {
            let text = self.text.slice(range.clone()).to_string();
            // Unwrapping also removes the single space that a wrap adds inside the delimiters.
            let unwrapped = text
                .strip_prefix(open)
                .and_then(|rest| rest.strip_suffix(close))
                .map(|inner| {
                    (
                        open.chars().count() + usize::from(inner.starts_with(' ')),
                        close.chars().count() + usize::from(inner.ends_with(' ')),
                    )
                });
            match unwrapped {
                Some((open_remove, close_remove)) if open_remove + close_remove <= range.len() => {
                    edits.push((range.start..range.start + open_remove, String::new()));
                    edits.push((range.end - close_remove..range.end, String::new()));
                }
                _ => {
                    edits.push((range.start..range.start, format!("{open} ")));
                    edits.push((range.end..range.end, format!(" {close}")));
                }
            }
        }
        self.apply_format_edits(edits, undo_limit)
    }

    /// Wraps each selection in `open` and `close`. A cursor wraps the word under it, or
    /// gets the pair around it when no word is there. Each selection then covers the text
    /// it wrapped, and the edit is one undo step.
    pub fn surround(&mut self, open: char, close: char, undo_limit: usize) -> Option<ChangeSet> {
        let ranges: Vec<Range<usize>> = self
            .selections
            .iter()
            .map(|selection| {
                let range = selection.range();
                if range.is_empty() {
                    word_range(&self.text, range.start)
                } else {
                    range
                }
            })
            .collect();
        let mut order: Vec<usize> = (0..ranges.len()).collect();
        order.sort_by_key(|&index| ranges[index].start);
        let (open, close) = (open.to_string(), close.to_string());
        let mut edits = Vec::with_capacity(order.len() * 2);
        let mut selections = self.selections.clone();
        // Each earlier wrap adds one opener and one closer before this range.
        let mut shift = 0;
        for index in order {
            let range = ranges[index].clone();
            edits.push((None, PlannedEdit::insert(range.start..range.start, &open)));
            edits.push((None, PlannedEdit::insert(range.end..range.end, &close)));
            let (start, end) = (range.start + shift + 1, range.end + shift + 1);
            let selection = self.selections[index];
            selections[index] = if selection.anchor <= selection.head {
                Selection {
                    anchor: start,
                    head: end,
                }
            } else {
                Selection {
                    anchor: end,
                    head: start,
                }
            };
            shift += 2;
        }
        self.apply_plans(Edit::Command, undo_limit, edits, selections)
    }

    /// The delimiter pairs of kind `delimiter` that surround each cursor, without repeats.
    /// Each pair is the offsets of its opening and closing delimiter.
    pub fn enclosing_pairs(&self, delimiter: char) -> Vec<(usize, usize)> {
        let mut pairs: Vec<_> = self
            .selections
            .iter()
            .filter_map(|selection| {
                crate::textobject::surrounding(&self.text, selection.head, delimiter)
            })
            .collect();
        pairs.sort_unstable();
        pairs.dedup();
        pairs
    }

    /// Replaces the delimiters of each pair with `delimiters`, or removes them when `None`.
    /// Selections keep their text. Pairs must be sorted and must not share a delimiter.
    pub fn rewrite_pairs(
        &mut self,
        pairs: &[(usize, usize)],
        delimiters: Option<(char, char)>,
        undo_limit: usize,
    ) -> Option<ChangeSet> {
        let (open, close) = delimiters.map_or((String::new(), String::new()), |(open, close)| {
            (open.to_string(), close.to_string())
        });
        let mut edits = Vec::with_capacity(pairs.len() * 2);
        for &(start, end) in pairs {
            edits.push((start..start + 1, open.clone()));
            edits.push((end..end + 1, close.clone()));
        }
        edits.sort_by_key(|(range, _)| range.start);
        self.apply_format_edits(edits, undo_limit)
    }

    /// Sets the indent used for new indentation. The text does not change.
    pub fn set_indentation(&mut self, indent: Indentation) {
        self.editing.indent = indent;
        self.goal_columns.clear();
    }

    /// Rewrites the leading whitespace of every line from the current indent to `to`, and
    /// makes `to` the indent of the buffer. Only leading whitespace changes, and the edit is
    /// one undo step. A line keeps its visual depth in whole levels of the current width,
    /// and any remainder stays as spaces.
    pub fn reindent(&mut self, to: Indentation, undo_limit: usize) -> Option<ChangeSet> {
        let from = self.editing.indent;
        let mut edits = Vec::new();
        for line in 0..self.text.len_lines() {
            let text = self.text.line(line);
            let leading = text
                .chars()
                .take_while(|&ch| ch == ' ' || ch == '\t')
                .count();
            if leading == 0 {
                continue;
            }
            let old = text.slice(..leading).to_string();
            let width = display_width(&old, from.width);
            let replacement = reindent_leading(width, from.width, to);
            if replacement != old {
                let start = self.text.line_to_char(line);
                edits.push((start..start + leading, replacement));
            }
        }
        let change = self.apply_format_edits(edits, undo_limit);
        self.set_indentation(to);
        change
    }

    pub fn format_on_save(&self) -> bool {
        self.editing.format_on_save
    }

    /// Edits made by the enabled save hooks: trailing spaces and tabs are removed from every
    /// line, and a final line break is added. Both happen in one undo step. Returns `None`
    /// when nothing changes.
    pub fn save_hooks(&mut self, undo_limit: usize) -> Option<ChangeSet> {
        let len = self.text.len_chars();
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        if self.editing.trim_trailing_whitespace {
            for line in 0..self.text.len_lines() {
                let content_end =
                    self.text.line_to_char(line) + line_content_len(self.text.line(line));
                // Count the blanks before the line break, scanning backwards.
                let mut chars = self.text.chars_at(content_end);
                let mut blanks = 0;
                while chars.prev().is_some_and(|ch| ch == ' ' || ch == '\t') {
                    blanks += 1;
                }
                if blanks > 0 {
                    edits.push((content_end - blanks..content_end, String::new()));
                }
            }
        }
        if self.editing.ensure_final_newline && len > 0 {
            // Trimming may have emptied the last line, which then ends after the previous break.
            let end = match edits.last() {
                Some((range, _)) if range.end == len => range.start,
                _ => len,
            };
            if end > 0 && self.text.char(end - 1) != '\n' {
                let eol = self.eol();
                match edits.last_mut() {
                    Some((range, value)) if range.end == len => *value = eol.to_owned(),
                    _ => edits.push((len..len, eol.to_owned())),
                }
            }
        }
        if edits.is_empty() {
            return None;
        }
        self.apply_format_edits(edits, undo_limit)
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

    /// Deletes from each cursor to where `direction` would move it. Selections are deleted
    /// as they are. A cursor that cannot move deletes one character in that direction.
    pub fn delete_to(&mut self, direction: Direction, undo_limit: usize) -> Option<ChangeSet> {
        let forward = matches!(
            direction,
            Direction::Right
                | Direction::WordRight
                | Direction::SubwordRight
                | Direction::LineEnd
                | Direction::End
        );
        self.edit(Edit::Command, undo_limit, |buffer, selection| {
            let range = selection.range();
            if !range.is_empty() {
                return PlannedEdit::delete(range);
            }
            let head = selection.head;
            let mut target = buffer.destination(head, direction, None);
            if target == head {
                target = buffer.grapheme_step(head, forward);
            }
            PlannedEdit::delete(head.min(target)..head.max(target))
        })
    }

    /// Moves every cursor by `lines` rows, for page motions. Extending keeps the anchors.
    pub fn move_pages(&mut self, down: bool, lines: usize, extend: bool, wrap: Option<usize>) {
        let direction = if down { Direction::Down } else { Direction::Up };
        for _ in 0..lines.max(1) {
            self.move_cursor(direction, extend, wrap);
        }
    }

    /// Selects whole lines, including each line break. A cursor selects its line. A
    /// selection that already covers whole lines grows by one line.
    pub fn select_lines(&mut self) {
        let len_lines = self.text.len_lines();
        let selections: Vec<Selection> = self
            .selections
            .iter()
            .copied()
            .map(|selection| {
                let range = selection.range();
                let (first, last_excl) = if range.is_empty() {
                    let line = self.text.char_to_line(range.start);
                    (line, line + 1)
                } else {
                    let first = self.text.char_to_line(range.start);
                    let end_line = self.text.char_to_line(range.end);
                    let whole = range.start == self.text.line_to_char(first)
                        && range.end == self.text.line_to_char(end_line);
                    let last_excl = if whole {
                        end_line + 1
                    } else if range.end == self.text.line_to_char(end_line) {
                        end_line
                    } else {
                        end_line + 1
                    };
                    (first, last_excl.max(first + 1))
                };
                Selection {
                    anchor: self.text.line_to_char(first),
                    head: self.text.line_to_char(last_excl.min(len_lines)),
                }
            })
            .collect();
        self.set_selections(selections);
    }

    /// Joins lines. Without a selection, joins the cursor line with the line below, or with
    /// the line above when `above`. A selection that spans lines joins all of them.
    pub fn join_lines(&mut self, above: bool, undo_limit: usize) -> Option<ChangeSet> {
        let len_lines = self.text.len_lines();
        let mut edits: Vec<(Option<usize>, PlannedEdit)> = Vec::new();
        for (index, selection) in self.selections.iter().copied().enumerate() {
            let range = selection.range();
            let first = self.text.char_to_line(range.start);
            let last = self.text.char_to_line(range.end);
            let (start, end) = if !range.is_empty() && last > first {
                (first, last)
            } else if above {
                (first.saturating_sub(1), first)
            } else {
                (first, first + 1)
            };
            let joins: Vec<usize> = if start < end && end < len_lines {
                (start..end).collect()
            } else {
                Vec::new()
            };
            if joins.is_empty() {
                // Nothing to join. The edit is empty, and it keeps this selection in place.
                edits.push((
                    Some(index),
                    PlannedEdit::delete(selection.head..selection.head),
                ));
                continue;
            }
            let count = joins.len();
            for (position, line) in joins.into_iter().enumerate() {
                let owner = (position + 1 == count).then_some(index);
                edits.push((owner, self.join_plan(line)));
            }
        }
        let selections = self.selections.clone();
        self.apply_plans(Edit::Command, undo_limit, edits, selections)
    }

    /// The edit that joins `line` with the line below it. Trailing blanks of `line` and
    /// leading blanks of the next line go. A single space is put between them, unless one
    /// side is empty.
    fn join_plan(&self, line: usize) -> PlannedEdit {
        let text = &self.text;
        let line_start = text.line_to_char(line);
        let mut tail = line_content_end(text, line);
        while tail > line_start && matches!(text.char(tail - 1), ' ' | '\t') {
            tail -= 1;
        }
        let next_end = line_content_end(text, line + 1);
        let mut head = text.line_to_char(line + 1);
        while head < next_end && matches!(text.char(head), ' ' | '\t') {
            head += 1;
        }
        if tail == line_start || head == next_end {
            PlannedEdit::delete(tail..head)
        } else {
            PlannedEdit::insert(tail..head, " ")
        }
    }

    /// Moves every line that a selection touches one row up or down, as one undo step.
    /// Line ends stay in their rows, so CRLF and a missing final newline keep their
    /// places. Selections move with their text. Returns `None` when a touched line is
    /// already at the edge of the file.
    pub fn move_lines(&mut self, down: bool, undo_limit: usize) -> Option<ChangeSet> {
        let text = &self.text;
        let phantom = text.len_chars() > 0 && text.char(text.len_chars() - 1) == '\n';
        let content_lines = text.len_lines() - usize::from(phantom);
        // The phantom line after a final line break is not a row that can move.
        let touched: BTreeSet<usize> = self
            .selected_lines()
            .into_iter()
            .filter(|&line| line < content_lines)
            .collect();
        let (Some(&first), Some(&last)) = (touched.first(), touched.last()) else {
            return None;
        };
        if (down && last + 1 >= content_lines) || (!down && first == 0) {
            return None;
        }
        // Runs of consecutive touched lines. Each run swaps with the line beside it.
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for &line in &touched {
            match runs.last_mut() {
                Some((_, end)) if *end + 1 == line => *end = line,
                _ => runs.push((line, line)),
            }
        }
        let lo = if down { first } else { first - 1 };
        let hi = if down { last + 1 } else { last };
        // `order[k]` is the old line that ends up at row `lo + k`.
        let mut order: Vec<usize> = (lo..=hi).collect();
        if down {
            // Bottom runs first, so the lines above them keep their rows.
            for &(start, end) in runs.iter().rev() {
                let neighbor = order.remove(end + 1 - lo);
                order.insert(start - lo, neighbor);
            }
        } else {
            for &(start, end) in &runs {
                let neighbor = order.remove(start - 1 - lo);
                order.insert(end - lo, neighbor);
            }
        }
        let mut newline = vec![0; hi + 1 - lo];
        for (row, &old) in order.iter().enumerate() {
            newline[old - lo] = row + lo;
        }
        let bodies: Vec<(String, String)> = (lo..=hi)
            .map(|line| {
                let line = text.line(line);
                let content = line_content_len(line);
                (
                    line.slice(..content).to_string(),
                    line.slice(content..).to_string(),
                )
            })
            .collect();
        // Start of each row in the new text, relative to the span start.
        let span_start = text.line_to_char(lo);
        let span_end = text.line_to_char(hi + 1);
        let mut row_starts = Vec::with_capacity(order.len());
        let mut new_text = String::new();
        let mut position = span_start;
        for (row, &old) in order.iter().enumerate() {
            // Line ends keep their row, so only the body moves.
            let body = &bodies[old - lo].0;
            let eol = &bodies[row].1;
            row_starts.push(position);
            new_text.push_str(body);
            new_text.push_str(eol);
            position += body.chars().count() + eol.chars().count();
        }
        let map = |offset: usize| {
            let line = text.char_to_line(offset);
            let column = offset - text.line_to_char(line);
            if line < lo || line > hi {
                return offset;
            }
            let after_run = down
                && column == 0
                && line > lo
                && touched.contains(&(line - 1))
                && !touched.contains(&line);
            if after_run {
                // A selection ending at the start of the line below the moved run ends after it.
                let row = newline[line - 1 - lo] + 1;
                return if row > hi {
                    span_end
                } else {
                    row_starts[row - lo]
                };
            }
            row_starts[newline[line - lo] - lo] + column
        };
        let selections = self
            .selections
            .iter()
            .map(|selection| Selection {
                anchor: map(selection.anchor),
                head: map(selection.head),
            })
            .collect();
        let inserted = new_text.chars().count();
        let edit = PlannedEdit::replace(
            span_start..span_end,
            Replacement::with_len(&new_text, inserted),
            inserted,
        );
        self.apply_plans(Edit::Command, undo_limit, vec![(None, edit)], selections)
    }

    /// Adds a selection at the next occurrence of the selected text, searching forward and
    /// then from the top. With no selection, the word under the cursor is selected first.
    /// Returns false when there is nothing to select or no other occurrence.
    pub fn select_next_occurrence(&mut self) -> bool {
        let Some(&last) = self.selections.last() else {
            return false;
        };
        let range = last.range();
        if range.is_empty() {
            let word = word_range(&self.text, last.head);
            if word.is_empty() {
                return false;
            }
            self.set_selections(vec![Selection {
                anchor: word.start,
                head: word.end,
            }]);
            return true;
        }
        let text = &self.text;
        let needle = text.slice(range.clone());
        let len = text.len_chars();
        // Forward from the selection, then from the top of the text.
        let found = occurrence_starts(text, needle, range.end, len)
            .chain(occurrence_starts(text, needle, 0, range.end))
            .find(|&start| {
                !self
                    .selections
                    .iter()
                    .any(|selection| selection.range() == (start..start + range.len()))
            });
        let Some(start) = found else {
            return false;
        };
        let mut selections = self.selections.clone();
        selections.push(Selection {
            anchor: start,
            head: start + range.len(),
        });
        self.set_selections(selections);
        true
    }

    /// Text that cut-to-line-end removes: each selection's text, or from each cursor to
    /// the end of its line, or the line break when the cursor is already at the end.
    pub fn text_to_line_end(&self) -> String {
        self.selections
            .iter()
            .map(|selection| {
                let range = selection.range();
                if !range.is_empty() {
                    return self.text.slice(range).to_string();
                }
                let head = selection.head;
                let line = self.text.char_to_line(head);
                let end = line_content_end(&self.text, line);
                let stop = if head < end {
                    end
                } else {
                    self.text
                        .line_to_char((line + 1).min(self.text.len_lines()))
                };
                self.text.slice(head..stop).to_string()
            })
            .collect()
    }

    /// Position of the bracket that pairs with the one at or before the cursor. The text is
    /// scanned as plain characters, so brackets in strings and comments count too.
    pub fn matching_bracket(&self) -> Option<usize> {
        self.bracket_pair(usize::MAX).map(|(_, partner)| partner)
    }

    /// `bracket_pair`, remembered until the text or the primary head changes. The renderer
    /// asks on every frame, so the scan does not repeat for each pane and frame.
    pub fn cached_bracket_pair(&self, limit: usize) -> Option<(usize, usize)> {
        let key = (self.version, self.selections[0].head, limit);
        if let Some((cached, found)) = self.bracket_cache.get()
            && cached == key
        {
            return found;
        }
        let found = self.bracket_pair(limit);
        self.bracket_cache.set(Some((key, found)));
        found
    }

    /// The bracket at or before the primary cursor and its partner, as char offsets. The
    /// search looks at most `limit` characters away from the bracket in either direction.
    pub fn bracket_pair(&self, limit: usize) -> Option<(usize, usize)> {
        let head = self.selections[0].head;
        let text = &self.text;
        let start = [Some(head), head.checked_sub(1)]
            .into_iter()
            .flatten()
            .find(|&index| {
                text.get_char(index)
                    .is_some_and(|ch| textobject::bracket_pair_of(ch).is_some())
            })?;
        let pair = textobject::bracket_pair_of(text.char(start))?;
        let partner = textobject::matching_offset(text, start, pair, limit)?;
        Some((start, partner))
    }

    pub fn cut_selection(&mut self, undo_limit: usize) -> Option<ChangeSet> {
        let selected = self.has_selection();
        self.edit(Edit::Command, undo_limit, |buffer, selection| {
            if selected {
                return PlannedEdit::delete(selection.range());
            }
            let text = buffer.text();
            let line = text.char_to_line(selection.head);
            let mut start = text.line_to_char(line);
            let end = text.line_to_char(line + 1);
            if line + 1 == text.len_lines() && start > 0 {
                // The final line has no terminator of its own (or is the empty line after a
                // trailing newline), so remove the preceding line break to make it disappear.
                start -= 1;
                if splits_crlf(text, start) {
                    start -= 1;
                }
            }
            PlannedEdit::delete(start..end)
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
        let edits = self.insert_plans(replacements);
        self.apply_plans(Edit::Command, undo_limit, edits, vec![self.selections[0]])
    }

    /// Plans an insertion of each replacement, with newlines normalized. The first one moves
    /// selection 0 to its end.
    fn insert_plans(
        &self,
        replacements: impl IntoIterator<Item = (Range<usize>, String)>,
    ) -> Vec<(Option<usize>, PlannedEdit)> {
        replacements
            .into_iter()
            .enumerate()
            .map(|(index, (range, value))| {
                (
                    (index == 0).then_some(0),
                    PlannedEdit::insert(range, &self.normalize_newlines(&value)),
                )
            })
            .collect()
    }

    pub fn complete(
        &mut self,
        primary: (Range<usize>, String),
        additional: Vec<(Range<usize>, String)>,
        undo_limit: usize,
    ) -> Option<ChangeSet> {
        let edits = self.insert_plans(std::iter::once(primary).chain(additional));
        self.apply_plans(Edit::Command, undo_limit, edits, self.selections.clone())
    }

    /// Replaces `range` with `text` for a completion preview. The edit adds no undo entry and
    /// keeps the redo stack. The caller puts the text back itself, so a cancelled preview
    /// leaves no trace in the history. `cursor` is the single cursor after the edit.
    pub fn preview_replace(
        &mut self,
        range: Range<usize>,
        text: &str,
        cursor: usize,
    ) -> Option<ChangeSet> {
        let redo = std::mem::take(&mut self.redo);
        let edits = vec![(None, PlannedEdit::insert(range, text))];
        let change = self.apply_plans(Edit::Command, 0, edits, vec![Selection::cursor(cursor)]);
        self.redo = redo;
        change
    }

    /// The revision that dirty tracking compares with the saved one.
    pub fn revision(&self) -> usize {
        self.revision
    }

    /// Sets the revision back, once a preview has put the text back exactly.
    pub fn set_revision(&mut self, revision: usize) {
        self.revision = revision;
    }

    pub fn apply_format_edits(
        &mut self,
        edits: Vec<(Range<usize>, String)>,
        undo_limit: usize,
    ) -> Option<ChangeSet> {
        let incoming = self.selections.clone();
        let edits = edits
            .into_iter()
            .map(|(range, value)| (None, PlannedEdit::insert(range, &value)))
            .collect();
        let change =
            self.apply_plans(Edit::Command, undo_limit, edits, vec![Selection::cursor(0)])?;
        self.set_selections(
            incoming
                .into_iter()
                .map(|selection| Selection {
                    anchor: change.map_offset(selection.anchor),
                    head: change.map_offset(selection.head),
                })
                .collect(),
        );
        Some(change)
    }

    fn edit(
        &mut self,
        kind: Edit,
        undo_limit: usize,
        plan: impl Fn(&Self, Selection) -> PlannedEdit,
    ) -> Option<ChangeSet> {
        let edits: Vec<_> = self
            .selections
            .iter()
            .enumerate()
            .map(|(index, &selection)| (Some(index), plan(self, selection)))
            .collect();
        self.apply_plans(kind, undo_limit, edits, self.selections.clone())
    }

    fn apply_plans(
        &mut self,
        kind: Edit,
        undo_limit: usize,
        edits: Vec<(Option<usize>, PlannedEdit)>,
        mut selections: Vec<Selection>,
    ) -> Option<ChangeSet> {
        // Edits are applied in position order, so the offsets below only move forward.
        let mut edits = edits;
        edits.sort_by_key(|(_, edit)| (edit.range.start, edit.range.end));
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
                // The inverse puts back the removed text, which has `range.len()` chars.
                inverse.push(TextEdit::with_len(
                    start..start + inserted,
                    Replacement::from(self.text.slice(range.clone())),
                    range.len(),
                ));
            }
            forward.push(TextEdit::with_len(range, replacement, inserted));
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
        ChangeSet {
            before_version,
            after_version: self.version,
            before,
            batches,
        }
    }

    fn snap_to_grapheme(&self, position: usize) -> usize {
        ceil_grapheme_boundary(self.text.slice(..), position)
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            selections: self.selections.clone(),
            revision: self.revision,
        }
    }

    /// The stack that undo (`redo` false) or redo (`redo` true) takes its entries from.
    fn history_stack(&mut self, redo: bool) -> &mut VecDeque<HistoryEntry> {
        if redo { &mut self.redo } else { &mut self.undo }
    }

    pub fn history(&mut self, redo: bool) -> Option<ChangeSet> {
        let HistoryEntry { snapshot, batches } = self.history_stack(redo).pop_back()?;
        // Undo replays the inverses newest first. Redo replays the forward edits oldest first.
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
        // The state we leave goes to the other stack.
        self.history_stack(!redo).push_back(current);
        self.text = snapshot.text;
        self.revision = snapshot.revision;
        self.set_selections(snapshot.selections);
        Some(self.finish_change(before, changes))
    }
}

/// The part where `old` and `new` differ, as `(start, old_end, new_end)` in chars. The common
/// prefix and suffix are left out. `start` is the same in both texts.
fn changed_span(old: &Rope, new: &Rope) -> (usize, usize, usize) {
    let prefix = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let (old_len, new_len) = (old.len_chars(), new.len_chars());
    let max_suffix = old_len.min(new_len) - prefix;
    let suffix = (0..max_suffix)
        .take_while(|&i| old.char(old_len - 1 - i) == new.char(new_len - 1 - i))
        .count();
    (prefix, old_len - suffix, new_len - suffix)
}

/// Starts of the occurrences of `needle` that lie inside `from..to`, in order. Like a string
/// search, an occurrence that starts inside an earlier one is skipped.
fn occurrence_starts<'a>(
    text: &'a Rope,
    needle: RopeSlice<'a>,
    from: usize,
    to: usize,
) -> impl Iterator<Item = usize> + 'a {
    let len = needle.len_chars();
    let mut next = from;
    std::iter::from_fn(move || {
        while next + len <= to {
            let start = next;
            if text.slice(start..start + len) == needle {
                next += len;
                return Some(start);
            }
            next += 1;
        }
        None
    })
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

/// Size and modification time of a file. A change in either means the file may differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiskStamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl DiskStamp {
    fn of(metadata: &fs::Metadata) -> Self {
        Self {
            len: metadata.len(),
            modified: metadata.modified().ok(),
        }
    }
}

fn disk_stamp(path: &Path) -> Option<DiskStamp> {
    fs::metadata(path).ok().as_ref().map(DiskStamp::of)
}

/// What the file on disk is compared to: unchanged, changed, or gone since the buffer was
/// read or saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskState {
    Unchanged,
    Changed,
    Deleted,
}

/// Bytes read first, to spot binary content before the whole file is read.
const SNIFF_BYTES: u64 = 8 * 1024;

/// The message for a file that cannot be edited as text.
pub const NOT_TEXT: &str = "Binary or non-UTF-8 file";

/// The message for a file that is not valid UTF-8. The app then asks for an encoding.
pub const NOT_UTF8: &str = "Not valid UTF-8";

/// The message for `path` when it cannot be edited as text.
pub fn not_text_error(path: &Path) -> String {
    format!("{NOT_TEXT}: {}", path.display())
}

/// Whether `error` says the file is valid text in some other encoding, not that it is binary.
pub fn is_not_utf8(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::InvalidData && error.to_string() == NOT_UTF8
}

/// Reads the first 8 KB of `file`. The caller reads the rest.
fn read_head(file: &mut fs::File) -> io::Result<Vec<u8>> {
    let mut head = Vec::new();
    file.take(SNIFF_BYTES).read_to_end(&mut head)?;
    Ok(head)
}

/// Whether the first 8 KB hold a NUL byte, which marks a binary file. UTF-16 text is not
/// binary, though: it has NUL bytes, and it is marked by a byte order mark.
fn is_binary_head(head: &[u8]) -> bool {
    head.contains(&0) && !has_utf16_bom(head)
}

/// Checks only the first 8 KB of `path` for NUL bytes, which mark a binary file. Cheap enough
/// to run before startup. The whole file is still validated when it is opened.
pub fn check_text_head(path: &Path) -> Result<(), String> {
    let mut file = fs::File::open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let head = read_head(&mut file).map_err(|error| format!("{}: {error}", path.display()))?;
    if is_binary_head(&head) {
        return Err(not_text_error(path));
    }
    Ok(())
}

/// Reads `path` as text in `codec`. A binary file (NUL in the first 8 KB) fails with
/// [`NOT_TEXT`], unless `codec` is UTF-16, where NUL bytes are normal. Bytes that `codec`
/// cannot decode fail with [`NOT_UTF8`] for UTF-8, or "Not valid <encoding>" otherwise. All
/// fail with kind `InvalidData`.
fn read_text(path: &Path, codec: &'static Encoding) -> io::Result<(Rope, TextEncoding)> {
    let mut file = fs::File::open(path)?;
    let mut bytes = read_head(&mut file)?;
    if is_binary_head(&bytes) && !is_utf16(codec) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, NOT_TEXT));
    }
    file.read_to_end(&mut bytes)?;
    let (text, encoding) = decode(&bytes, codec).ok_or_else(|| {
        let message = if is_utf8(codec) {
            NOT_UTF8.to_owned()
        } else {
            format!("Not valid {}", codec.name())
        };
        io::Error::new(io::ErrorKind::InvalidData, message)
    })?;
    Ok((Rope::from_str(&text), encoding))
}

fn read_file(path: &Path, codec: &'static Encoding) -> io::Result<Option<(Rope, TextEncoding)>> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => read_text(path, codec).map(Some),
        Ok(_) => Err(io::Error::other("Expected a regular file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Follows a chain of symlinks to the path that a write must go to. Writing over a symlink
/// with a rename would replace the link with a regular file. A dangling link resolves to its
/// missing target.
fn resolve_link(path: &Path) -> io::Result<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..40 {
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let link = fs::read_link(&current)?;
                current = if link.is_absolute() {
                    link
                } else {
                    current.parent().unwrap_or(Path::new(".")).join(link)
                };
            }
            _ => return Ok(current),
        }
    }
    Err(io::Error::other("Too many levels of symbolic links"))
}

/// Writes `bytes` to `target`, which is not a symlink. With `atomic`, an existing file is
/// replaced by renaming a temporary file over it, so a crash never leaves a half-written
/// file, and a new file is created with a rename. Only when `replace` is set may an existing
/// file be replaced. The file is written in place instead when `atomic` is false, or when a
/// rename would lose something: a hard link (the other names would be split off), the owner
/// (which cannot be kept without root), or a folder that does not allow a temporary file.
fn write_file(target: &Path, bytes: &[u8], replace: bool, atomic: bool) -> io::Result<()> {
    let metadata = match fs::metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return if atomic {
                write_new(target, bytes, replace)
            } else {
                create_in_place(target, bytes, replace)
            };
        }
        Err(error) => return Err(error),
    };
    if !metadata.is_file() {
        return Err(io::Error::other("Expected a regular file"));
    }
    if atomic && !is_hard_linked(&metadata) {
        let staged = match stage(target, bytes, &metadata) {
            Ok(staged) => staged,
            // The folder does not allow a temporary file, so the file is written in place.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                return write_in_place(target, bytes);
            }
            // Any other failure, such as a full disk, is reported. The file is left untouched.
            Err(error) => return Err(error),
        };
        match keep_owner(staged.path(), &metadata) {
            Ok(()) => {
                return staged
                    .persist(target)
                    .map(|_| ())
                    .map_err(|error| error.error);
            }
            // Without root the owner cannot be kept, so the file is written in place instead.
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
            Err(error) => return Err(error),
        }
    }
    write_in_place(target, bytes)
}

/// Creates `target` in place, which fails if the file appeared meanwhile unless `replace` is
/// set. Used for a new file when `atomic_save` is off.
fn create_in_place(target: &Path, bytes: &[u8], replace: bool) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).truncate(true);
    if replace {
        options.create(true);
    } else {
        options.create_new(true);
    }
    let mut file = options.open(target)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Creates `target` with a rename, which fails if the file appeared meanwhile unless
/// `replace` is set.
fn write_new(target: &Path, bytes: &[u8], replace: bool) -> io::Result<()> {
    let parent = target.parent().unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.as_file_mut().write_all(bytes)?;
    file.as_file().sync_all()?;
    let persisted = if replace {
        file.persist(target)
    } else {
        file.persist_noclobber(target)
    };
    persisted.map(|_| ()).map_err(|error| error.error)
}

/// Writes `bytes` to a temporary file beside `target`, with the permissions of the existing
/// file `metadata`. The owner is set by the caller. An error means nothing was replaced.
fn stage(
    target: &Path,
    bytes: &[u8],
    metadata: &fs::Metadata,
) -> io::Result<tempfile::NamedTempFile> {
    let parent = target.parent().unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.as_file_mut().write_all(bytes)?;
    file.as_file().set_permissions(metadata.permissions())?;
    file.as_file().sync_all()?;
    Ok(file)
}

/// Rewrites the file in place. The file keeps its inode, owner, and hard links.
///
/// The old bytes are overwritten rather than truncated first, and the length is set last. If
/// the write fails (for example, the disk is full), the file is never left empty. It may
/// hold a mix of old and new bytes, and the error is returned to the user.
fn write_in_place(target: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new().write(true).open(target)?;
    file.write_all(bytes)?;
    file.set_len(bytes.len() as u64)?;
    file.sync_all()
}

#[cfg(unix)]
fn is_hard_linked(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.nlink() > 1
}

#[cfg(not(unix))]
fn is_hard_linked(_: &fs::Metadata) -> bool {
    false
}

/// Gives the temporary file the owner and group of the original. Changing them needs
/// privileges, so a failure makes the caller write in place instead.
#[cfg(unix)]
fn keep_owner(temp: &Path, original: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, chown};
    let current = fs::metadata(temp)?;
    if current.uid() == original.uid() && current.gid() == original.gid() {
        return Ok(());
    }
    chown(temp, Some(original.uid()), Some(original.gid()))
}

#[cfg(not(unix))]
fn keep_owner(_: &Path, _: &fs::Metadata) -> io::Result<()> {
    Ok(())
}

/// Leading whitespace for a visual `width` in the indent `to`. Whole levels of `from_width`
/// become indent units of `to`, and the remainder is spaces.
fn reindent_leading(width: usize, from_width: usize, to: Indentation) -> String {
    let from_width = from_width.max(1);
    let level = width / from_width;
    let remainder = width % from_width;
    if to.tabs {
        format!("{}{}", "\t".repeat(level), " ".repeat(remainder))
    } else {
        " ".repeat(level * to.width + remainder)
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
    fn adopt_disk_text_is_one_clean_undoable_edit_that_keeps_cursors() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_owned();
        std::fs::write(&path, "alpha\nbeta\ngamma\n").unwrap();
        let mut buffer = Buffer::new(Some(path.clone())).unwrap();
        buffer.set_selections(vec![Selection::cursor(2)]);

        std::fs::write(&path, "alpha\nbeta\ngamma\nomega\n").unwrap();
        assert_eq!(buffer.disk_state(), DiskState::Changed);
        let fresh = Buffer::new(Some(path)).unwrap();
        let change = buffer.adopt_disk_text(fresh, 10).unwrap();

        assert_eq!(buffer.text().to_string(), "alpha\nbeta\ngamma\nomega\n");
        assert_eq!(change.batches.len(), 1);
        assert_eq!(buffer.selections(), [Selection::cursor(2)]);
        assert!(!buffer.dirty());
        assert_eq!(buffer.disk_state(), DiskState::Unchanged);

        // Undo goes back to the old text, which no longer matches the file, so it is dirty.
        buffer.history(false).unwrap();
        assert_eq!(buffer.text().to_string(), "alpha\nbeta\ngamma\n");
        assert!(buffer.dirty());
        buffer.history(true).unwrap();
        assert_eq!(buffer.text().to_string(), "alpha\nbeta\ngamma\nomega\n");
        assert!(!buffer.dirty());
    }

    #[test]
    fn adopt_disk_text_replaces_only_the_changed_middle() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_owned();
        std::fs::write(&path, "alpha\nbeta\ngamma\n").unwrap();
        let mut buffer = Buffer::new(Some(path.clone())).unwrap();
        buffer.set_selections(vec![Selection::cursor(1), Selection::cursor(15)]);

        std::fs::write(&path, "alpha\nBETA\ngamma\n").unwrap();
        let fresh = Buffer::new(Some(path)).unwrap();
        let change = buffer.adopt_disk_text(fresh, 10).unwrap();

        assert_eq!(buffer.text().to_string(), "alpha\nBETA\ngamma\n");
        assert_eq!(replay(&change).to_string(), "alpha\nBETA\ngamma\n");
        assert_eq!(
            buffer.selections(),
            [Selection::cursor(1), Selection::cursor(15)]
        );
        assert!(!buffer.dirty());
    }

    #[test]
    fn adopt_disk_text_with_equal_text_only_refreshes_the_saved_state() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let path = file.path().to_owned();
        std::fs::write(&path, "alpha\n").unwrap();
        let mut buffer = Buffer::new(Some(path.clone())).unwrap();
        buffer.set_selections(vec![Selection::cursor(5)]);
        buffer.type_character('x', 10).unwrap();
        assert!(buffer.dirty());

        // The file now holds exactly what the buffer has, so nothing is edited.
        std::fs::write(&path, "alphax\n").unwrap();
        let fresh = Buffer::new(Some(path)).unwrap();
        assert!(buffer.adopt_disk_text(fresh, 10).is_none());

        assert_eq!(buffer.text().to_string(), "alphax\n");
        assert_eq!(buffer.selections(), [Selection::cursor(6)]);
        assert!(!buffer.dirty());
        assert_eq!(buffer.disk_state(), DiskState::Unchanged);
    }

    #[test]
    fn clipboard_line_actions_deduplicate_and_preserve_crlf() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "alpha\r\nbeta\r\ngamma").unwrap();
        let mut buffer = Buffer::new(Some(file.path().to_owned())).unwrap();
        buffer.set_selections(vec![
            Selection::cursor(1),
            Selection::cursor(3),
            Selection::cursor(15),
        ]);
        assert_eq!(buffer.clipboard_text().as_deref(), Some("alpha\r\ngamma"));
        buffer.cut_selection(10).unwrap();
        assert_eq!(buffer.text().to_string(), "beta");
        buffer.history(false).unwrap();
        assert_eq!(buffer.text().to_string(), "alpha\r\nbeta\r\ngamma");
        assert_eq!(buffer.selections().len(), 3);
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
    fn history_limit_keeps_recent_groups_and_zero_disables_undo() {
        let mut buffer = Buffer::new(None).unwrap();
        for text in ["a", "b", "c", "d"] {
            buffer.type_text(text, Edit::Command, 3);
        }
        for _ in 0..4 {
            buffer.history(false);
        }
        assert_eq!(buffer.text.to_string(), "a");

        for _ in 0..4 {
            buffer.history(true);
        }
        assert_eq!(buffer.text.to_string(), "abcd");

        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("e", Edit::Typing, 0);
        buffer.history(false);
        assert_eq!(buffer.text.to_string(), "e");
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
    fn cut_on_the_empty_line_after_a_trailing_newline_removes_that_break() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("abc\ndef\n", Edit::Command, 1000);
        buffer.set_selections(vec![Selection::cursor(8)]);
        buffer.cut_selection(1000);
        assert_eq!(buffer.text.to_string(), "abc\ndef");
    }

    #[test]
    fn crlf_files_keep_crlf_for_replacements_and_copied_selections() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.txt");
        fs::write(&path, "a\r\nb\r\n").unwrap();
        let mut buffer = Buffer::new(Some(path)).unwrap();
        buffer.replace_matches(vec![(0..1, "x\ny".into())], 10);
        assert_eq!(buffer.text.to_string(), "x\r\ny\r\nb\r\n");
        buffer.set_selections(vec![
            Selection { anchor: 0, head: 1 },
            Selection { anchor: 3, head: 4 },
        ]);
        assert_eq!(buffer.selected_text().as_deref(), Some("x\r\ny"));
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
        assert!(buffer.save(path.clone(), false, true).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "external");
        assert!(buffer.dirty());

        buffer.save(path.clone(), true, true).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "new\r\nfirst\r\nsecond");
        assert!(!buffer.disk_changed().unwrap());
        assert!(!buffer.dirty());
    }

    #[test]
    fn disk_state_follows_the_file_from_read_to_save_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "one\n").unwrap();
        let mut buffer = Buffer::new(Some(path.clone())).unwrap();
        assert_eq!(buffer.disk_state(), DiskState::Unchanged);
        // A different length always changes the stamp, even within one timestamp tick.
        fs::write(&path, "two two\n").unwrap();
        assert_eq!(buffer.disk_state(), DiskState::Changed);
        buffer.save(path.clone(), true, true).unwrap();
        assert_eq!(buffer.disk_state(), DiskState::Unchanged);
        fs::remove_file(&path).unwrap();
        assert_eq!(buffer.disk_state(), DiskState::Deleted);
        assert_eq!(
            Buffer::new(None).unwrap().disk_state(),
            DiskState::Unchanged
        );
    }

    #[test]
    fn copied_pieces_go_one_per_cursor_in_position_order_as_one_undo_step() {
        let mut buffer = buffer_with("one two three");
        buffer.set_selections(vec![
            Selection {
                anchor: 8,
                head: 13,
            },
            Selection { anchor: 0, head: 3 },
        ]);
        assert_eq!(
            buffer.selected_pieces(),
            Some(vec!["one".to_owned(), "three".to_owned()])
        );
        // A single selection is not a multi-selection copy.
        buffer.set_selections(vec![Selection { anchor: 0, head: 3 }]);
        assert_eq!(buffer.selected_pieces(), None);

        buffer.set_selections(vec![Selection::cursor(4), Selection::cursor(0)]);
        buffer
            .insert_pieces(&["A".to_owned(), "B".to_owned()], 10)
            .unwrap();
        // The cursor at 0 gets the first piece, and the cursor at 4 the second.
        assert_eq!(buffer.text().to_string(), "Aone Btwo three");
        buffer.history(false).unwrap();
        assert_eq!(buffer.text().to_string(), "one two three");
    }

    #[test]
    fn stdin_text_is_a_dirty_unnamed_buffer_that_keeps_its_line_endings() {
        let buffer = Buffer::from_input("a\r\nb\n");
        assert!(buffer.dirty());
        assert!(buffer.path.is_none());
        assert_eq!(buffer.text().to_string(), "a\r\nb\n");
    }

    #[test]
    fn binary_and_non_utf8_files_are_refused_as_text() {
        let dir = tempfile::tempdir().unwrap();
        let nul = dir.path().join("nul.bin");
        fs::write(&nul, b"abc\0def").unwrap();
        let latin = dir.path().join("latin.txt");
        fs::write(&latin, b"caf\xe9\n").unwrap();
        let text = dir.path().join("text.txt");
        fs::write(&text, "héllo\n").unwrap();

        assert_eq!(check_text_head(&nul), Err(not_text_error(&nul)));
        assert!(check_text_head(&text).is_ok());
        let error = Buffer::new(Some(nul.clone())).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        let error = Buffer::new(Some(latin)).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            Buffer::new(Some(text)).unwrap().text().to_string(),
            "héllo\n"
        );
    }

    #[test]
    fn horizontal_and_vertical_moves_follow_graphemes_and_visual_columns() {
        // A CRLF file, so that the break is really "\r\n" in the rope.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("graphemes.txt");
        fs::write(&path, "a\t한e\u{301}\tb\r\nxxxxxxxxx\r\n").unwrap();
        let mut buffer = Buffer::new(Some(path)).unwrap();
        // Tab stops are 4 wide by default; 한 is 2 cells; e + U+0301 is one grapheme.
        assert_eq!(buffer.cell_column(6), 8);
        assert_eq!(buffer.cell_column(5), 7);
        assert_eq!(buffer.cell_column(4), 7);

        buffer.set_selections(vec![Selection::cursor(2)]);
        buffer.move_cursor(Direction::Right, false, None);
        assert_eq!(buffer.selections(), [Selection::cursor(3)]);
        buffer.move_cursor(Direction::Right, false, None);
        assert_eq!(buffer.selections(), [Selection::cursor(5)]);
        buffer.move_cursor(Direction::Left, false, None);
        assert_eq!(buffer.selections(), [Selection::cursor(3)]);

        // Column 8 on the next line (which starts at char 9) is char 17.
        buffer.set_selections(vec![Selection::cursor(6)]);
        buffer.move_cursor(Direction::Down, false, None);
        assert_eq!(buffer.selections(), [Selection::cursor(17)]);
        buffer.move_cursor(Direction::LineEnd, false, None);
        assert_eq!(buffer.selections(), [Selection::cursor(18)]);

        // A CRLF break is one grapheme: stepping left from the next line's start skips both chars.
        buffer.set_selections(vec![Selection::cursor(9)]);
        buffer.move_cursor(Direction::Left, false, None);
        assert_eq!(buffer.selections(), [Selection::cursor(7)]);
        buffer.move_cursor(Direction::Right, false, None);
        assert_eq!(buffer.selections(), [Selection::cursor(9)]);
    }

    fn buffer_with(text: &str) -> Buffer {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text(text, Edit::Command, 0);
        buffer
    }

    #[test]
    fn smart_home_toggles_between_first_word_and_column_zero() {
        let mut buffer = buffer_with("  abc");
        buffer.set_selections(vec![Selection::cursor(5)]);
        buffer.move_cursor(Direction::SmartLineStart, false, None);
        assert_eq!(buffer.selections(), [Selection::cursor(2)]);
        buffer.move_cursor(Direction::SmartLineStart, false, None);
        assert_eq!(buffer.selections(), [Selection::cursor(0)]);
        buffer.move_cursor(Direction::SmartLineStart, false, None);
        assert_eq!(buffer.selections(), [Selection::cursor(2)]);
    }

    #[test]
    fn reindent_turns_spaces_into_tabs_and_keeps_the_remainder_as_spaces() {
        // The default indent is four spaces.
        let mut buffer = buffer_with("def:\n    if x:\n        y\n  z\n     w\n");
        let tabs = Indentation {
            tabs: true,
            width: 4,
        };
        buffer.reindent(tabs, 10).unwrap();
        assert_eq!(
            buffer.text().to_string(),
            "def:\n\tif x:\n\t\ty\n  z\n\t w\n"
        );
        assert!(buffer.indentation().tabs);
        // One undo step restores the text, and the indent is not part of it.
        buffer.history(false).unwrap();
        assert_eq!(
            buffer.text().to_string(),
            "def:\n    if x:\n        y\n  z\n     w\n"
        );
    }

    #[test]
    fn reindent_changes_width_and_converts_tabs_by_visual_width() {
        let mut buffer = buffer_with("a\n    b\n        c\n");
        buffer
            .reindent(
                Indentation {
                    tabs: false,
                    width: 2,
                },
                0,
            )
            .unwrap();
        assert_eq!(buffer.text().to_string(), "a\n  b\n    c\n");

        let mut buffer = buffer_with("\t\tx\n\t x\n");
        buffer.set_indentation(Indentation {
            tabs: true,
            width: 4,
        });
        buffer
            .reindent(
                Indentation {
                    tabs: false,
                    width: 2,
                },
                0,
            )
            .unwrap();
        // A tab at column 1 of four is four cells, so the second line is five cells deep.
        assert_eq!(buffer.text().to_string(), "    x\n   x\n");
        assert!(!buffer.indentation().tabs);
    }

    #[test]
    fn surround_wraps_each_selection_and_the_word_under_a_cursor() {
        let mut buffer = buffer_with("ab cd");
        buffer.set_selections(vec![Selection { anchor: 0, head: 2 }, Selection::cursor(4)]);
        buffer.surround('(', ')', 10).unwrap();
        assert_eq!(buffer.text().to_string(), "(ab) (cd)");
        assert_eq!(
            buffer.selections(),
            [
                Selection { anchor: 1, head: 3 },
                Selection { anchor: 6, head: 8 }
            ]
        );
        buffer.history(false).unwrap();
        assert_eq!(buffer.text().to_string(), "ab cd");
    }

    #[test]
    fn rewrite_pairs_replaces_or_removes_the_delimiters_of_the_pair_at_each_cursor() {
        let mut buffer = buffer_with("f(a [b] c)");
        buffer.set_selections(vec![Selection::cursor(5)]);
        let pairs = buffer.enclosing_pairs('[');
        assert_eq!(pairs, [(4, 6)]);
        buffer.rewrite_pairs(&pairs, Some(('{', '}')), 10).unwrap();
        assert_eq!(buffer.text().to_string(), "f(a {b} c)");
        let pairs = buffer.enclosing_pairs('(');
        buffer.rewrite_pairs(&pairs, None, 10).unwrap();
        assert_eq!(buffer.text().to_string(), "fa {b} c");
        assert!(buffer.enclosing_pairs('(').is_empty());
    }

    #[test]
    fn a_new_path_starts_clean_and_saving_into_a_missing_folder_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new.txt");
        let mut buffer = Buffer::new(Some(path.clone())).unwrap();
        assert!(!buffer.dirty());
        buffer.type_text("x", Edit::Command, 0);
        assert!(buffer.dirty());
        let missing = dir.path().join("missing").join("a.txt");
        let error = buffer.save(missing, false, true).unwrap_err();
        assert!(error.to_string().contains("Folder does not exist"));
        buffer.save(path.clone(), false, true).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "x");
    }

    fn configured(text: &str, options: EditingOptions) -> Buffer {
        let mut buffer = buffer_with(text);
        buffer.configure_editing(options);
        buffer
    }

    #[test]
    fn toggle_comment_comments_at_the_smallest_indent_and_skips_blank_lines() {
        let mut buffer = configured(
            "  a\n\n    b\n",
            EditingOptions {
                comment: Some("//".into()),
                ..EditingOptions::default()
            },
        );
        buffer.set_selections(vec![Selection { anchor: 0, head: 9 }]);
        buffer.toggle_comment(10).unwrap();
        assert_eq!(buffer.text().to_string(), "  // a\n\n  //   b\n");
        // Every non-blank line is commented now, so the same selection uncomments.
        buffer.set_selections(vec![Selection {
            anchor: 0,
            head: 13,
        }]);
        buffer.toggle_comment(10).unwrap();
        assert_eq!(buffer.text().to_string(), "  a\n\n    b\n");
        // Each toggle is one undo step.
        buffer.history(false).unwrap();
        assert_eq!(buffer.text().to_string(), "  // a\n\n  //   b\n");
    }

    #[test]
    fn toggle_comment_mixed_lines_are_all_commented_and_cursors_share_one_step() {
        // Loaded from a file, so the CRLF line endings are kept in the text.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "# a\r\nb\r\n").unwrap();
        let mut buffer = Buffer::new(Some(path)).unwrap();
        buffer.configure_editing(EditingOptions {
            comment: Some("#".into()),
            ..EditingOptions::default()
        });
        buffer.set_selections(vec![Selection::cursor(0), Selection::cursor(5)]);
        buffer.toggle_comment(10).unwrap();
        assert_eq!(buffer.text().to_string(), "# # a\r\n# b\r\n");
        buffer.history(false).unwrap();
        assert_eq!(buffer.text().to_string(), "# a\r\nb\r\n");
    }

    #[test]
    fn toggle_comment_uncomments_without_a_space_and_refuses_blank_lines() {
        let mut buffer = configured(
            "#x\n#  y\n",
            EditingOptions {
                comment: Some("#".into()),
                ..EditingOptions::default()
            },
        );
        buffer.set_selections(vec![Selection { anchor: 0, head: 7 }]);
        buffer.toggle_comment(10).unwrap();
        assert_eq!(buffer.text().to_string(), "x\n y\n");

        let mut blank = configured(
            "\n",
            EditingOptions {
                comment: Some("#".into()),
                ..EditingOptions::default()
            },
        );
        assert!(blank.toggle_comment(10).is_none());
        assert_eq!(blank.text().to_string(), "\n");
    }

    #[test]
    fn toggle_comment_wraps_with_block_delimiters_without_a_line_token() {
        let block = EditingOptions {
            block_comment: Some(("<!--".into(), "-->".into())),
            ..EditingOptions::default()
        };
        let mut buffer = configured("<p>x</p>\n", block.clone());
        buffer.set_selections(vec![Selection { anchor: 0, head: 8 }]);
        buffer.toggle_comment(10).unwrap();
        assert_eq!(buffer.text().to_string(), "<!-- <p>x</p> -->\n");
        buffer.set_selections(vec![Selection {
            anchor: 0,
            head: 17,
        }]);
        buffer.toggle_comment(10).unwrap();
        assert_eq!(buffer.text().to_string(), "<p>x</p>\n");

        // Without a selection, the text of the cursor line is wrapped after its indent.
        let mut cursor = configured("  x\n", block);
        cursor.set_selections(vec![Selection::cursor(0)]);
        cursor.toggle_comment(10).unwrap();
        assert_eq!(cursor.text().to_string(), "  <!-- x -->\n");
    }

    #[test]
    fn toggle_comment_does_nothing_without_comment_tokens() {
        let mut buffer = buffer_with("a\n");
        assert_eq!(buffer.comment_tokens(), (None, None));
        assert!(buffer.toggle_comment(10).is_none());
    }

    #[test]
    fn save_hooks_trim_trailing_whitespace_and_add_a_final_newline_in_one_step() {
        let mut buffer = buffer_with("a  \n\tb\t\n  ");
        buffer.configure_editing(EditingOptions {
            trim_trailing_whitespace: Some(true),
            ensure_final_newline: Some(true),
            ..EditingOptions::default()
        });
        buffer.set_selections(vec![Selection::cursor(4)]);
        buffer.save_hooks(10).unwrap();
        assert_eq!(buffer.text().to_string(), "a\n\tb\n");
        buffer.history(false).unwrap();
        assert_eq!(buffer.text().to_string(), "a  \n\tb\t\n  ");

        let mut plain = buffer_with("a  ");
        plain.configure_editing(EditingOptions {
            trim_trailing_whitespace: Some(true),
            ensure_final_newline: Some(true),
            ..EditingOptions::default()
        });
        plain.save_hooks(10).unwrap();
        assert_eq!(plain.text().to_string(), "a\n");
        // Already clean: nothing to change.
        assert!(plain.save_hooks(10).is_none());
    }

    #[test]
    fn save_hooks_do_nothing_unless_enabled() {
        let mut buffer = buffer_with("a  ");
        assert!(buffer.save_hooks(10).is_none());
        assert!(!buffer.format_on_save());
        assert_eq!(buffer.text().to_string(), "a  ");
    }

    #[test]
    fn move_lines_swaps_one_row_and_keeps_selections_on_their_text() {
        let mut buffer = buffer_with("a\nb\nc\n");
        buffer.set_selections(vec![Selection::cursor(2)]);
        buffer.move_lines(true, 10).unwrap();
        assert_eq!(buffer.text().to_string(), "a\nc\nb\n");
        assert_eq!(buffer.selections(), [Selection::cursor(4)]);
        buffer.move_lines(false, 10).unwrap();
        assert_eq!(buffer.text().to_string(), "a\nb\nc\n");
        assert_eq!(buffer.selections(), [Selection::cursor(2)]);
        // One undo step per move.
        buffer.history(false).unwrap();
        assert_eq!(buffer.text().to_string(), "a\nc\nb\n");
        buffer.history(false).unwrap();
        assert_eq!(buffer.text().to_string(), "a\nb\nc\n");
    }

    #[test]
    fn move_lines_moves_a_selected_block_and_refuses_at_the_edges() {
        // Lines 1 and 2 are selected. The selection still covers them after the move.
        let mut buffer = buffer_with("a\nb\nc\nd");
        buffer.set_selections(vec![Selection { anchor: 2, head: 5 }]);
        buffer.move_lines(true, 0).unwrap();
        assert_eq!(buffer.text().to_string(), "a\nd\nb\nc");
        assert_eq!(buffer.selections(), [Selection { anchor: 4, head: 7 }]);
        buffer.move_lines(false, 0).unwrap();
        assert_eq!(buffer.text().to_string(), "a\nb\nc\nd");
        assert_eq!(buffer.selections(), [Selection { anchor: 2, head: 5 }]);

        let mut buffer = buffer_with("a\nb");
        buffer.set_selections(vec![Selection::cursor(0)]);
        assert!(buffer.move_lines(false, 0).is_none());
        buffer.set_selections(vec![Selection::cursor(2)]);
        assert!(buffer.move_lines(true, 0).is_none());
        assert_eq!(buffer.text().to_string(), "a\nb");
    }

    #[test]
    fn move_lines_keeps_line_ends_in_place() {
        // The last line has no line end, so moving across it keeps the file without one.
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.txt");
        fs::write(&path, "a\r\nb\r\nc").unwrap();
        let mut buffer = Buffer::new(Some(path)).unwrap();
        buffer.set_selections(vec![Selection::cursor(0)]);
        buffer.move_lines(true, 0).unwrap();
        assert_eq!(buffer.text().to_string(), "b\r\na\r\nc");
        buffer.set_selections(vec![Selection::cursor(4)]);
        buffer.move_lines(true, 0).unwrap();
        assert_eq!(buffer.text().to_string(), "b\r\nc\r\na");
    }

    #[test]
    fn move_lines_handles_several_runs_at_once() {
        let mut buffer = buffer_with("a\nb\nc\nd\ne");
        buffer.set_selections(vec![Selection::cursor(0), Selection::cursor(4)]);
        buffer.move_lines(true, 0).unwrap();
        assert_eq!(buffer.text().to_string(), "b\na\nd\nc\ne");
    }

    #[test]
    fn join_lines_puts_one_space_between_and_trims_the_edges() {
        let mut buffer = buffer_with("a  \n   b\nc");
        buffer.set_selections(vec![Selection::cursor(0)]);
        buffer.join_lines(false, 0);
        assert_eq!(buffer.text().to_string(), "a b\nc");

        let mut buffer = buffer_with("x\ny");
        buffer.set_selections(vec![Selection::cursor(2)]);
        buffer.join_lines(true, 0);
        assert_eq!(buffer.text().to_string(), "x y");

        // A selection that spans lines joins all of them.
        let mut buffer = buffer_with("a\nb\nc");
        buffer.set_selections(vec![Selection { anchor: 0, head: 5 }]);
        buffer.join_lines(false, 0);
        assert_eq!(buffer.text().to_string(), "a b c");
    }

    #[test]
    fn bracket_pair_scan_is_bounded_by_the_limit() {
        let mut buffer = buffer_with("(a)  ");
        buffer.set_selections(vec![Selection::cursor(0)]);
        assert_eq!(buffer.bracket_pair(3), Some((0, 2)));
        assert_eq!(buffer.bracket_pair(2), None);
        buffer.set_selections(vec![Selection::cursor(3)]);
        assert_eq!(buffer.bracket_pair(3), Some((2, 0)));
        assert_eq!(buffer.matching_bracket(), Some(0));
    }

    #[test]
    fn matching_bracket_pairs_nested_brackets_in_both_directions() {
        let mut buffer = buffer_with("f(a[1], {x})");
        buffer.set_selections(vec![Selection::cursor(1)]);
        assert_eq!(buffer.matching_bracket(), Some(11));
        buffer.set_selections(vec![Selection::cursor(3)]);
        assert_eq!(buffer.matching_bracket(), Some(5));
        buffer.set_selections(vec![Selection::cursor(11)]);
        assert_eq!(buffer.matching_bracket(), Some(1));
        // The cursor after `a` still matches the bracket just before it.
        buffer.set_selections(vec![Selection::cursor(2)]);
        assert_eq!(buffer.matching_bracket(), Some(11));
    }

    #[test]
    fn next_occurrence_selects_the_word_then_each_match_in_turn() {
        let mut buffer = buffer_with("foo bar foo");
        buffer.set_selections(vec![Selection::cursor(0)]);
        assert!(buffer.select_next_occurrence());
        assert_eq!(Selection::ranges(buffer.selections()), vec![0..3]);
        assert!(buffer.select_next_occurrence());
        assert_eq!(Selection::ranges(buffer.selections()), vec![0..3, 8..11]);
        assert!(!buffer.select_next_occurrence());
    }

    #[test]
    fn page_moves_by_rows_and_select_lines_grows_by_one_line() {
        let mut buffer = buffer_with("a\nb\nc\nd\ne\n");
        buffer.set_selections(vec![Selection::cursor(0)]);
        buffer.move_pages(true, 3, false, None);
        assert_eq!(buffer.selections(), [Selection::cursor(6)]);

        let mut buffer = buffer_with("one\ntwo\nthree");
        buffer.set_selections(vec![Selection::cursor(1)]);
        buffer.select_lines();
        assert_eq!(Selection::ranges(buffer.selections()), vec![0..4]);
        buffer.select_lines();
        assert_eq!(Selection::ranges(buffer.selections()), vec![0..8]);
    }

    #[test]
    fn delete_to_removes_a_word_or_one_character_at_a_line_end() {
        let mut buffer = buffer_with("foo bar");
        buffer.set_selections(vec![Selection::cursor(0)]);
        buffer.delete_to(Direction::WordRight, 0);
        assert_eq!(buffer.text().to_string(), "bar");

        // At the end of a line, cut-to-line-end removes the line break.
        let mut buffer = buffer_with("ab\ncd");
        buffer.set_selections(vec![Selection::cursor(2)]);
        buffer.delete_to(Direction::LineEnd, 0);
        assert_eq!(buffer.text().to_string(), "abcd");
    }

    fn encoded(codec: &'static Encoding, bom: bool) -> TextEncoding {
        TextEncoding { codec, bom }
    }

    #[test]
    fn euc_kr_file_is_refused_as_utf8_then_opens_and_saves_in_euc_kr() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("korean.txt");
        let bytes = encode("안녕\n", encoded(encoding_rs::EUC_KR, false)).unwrap();
        fs::write(&path, &bytes).unwrap();

        let error = Buffer::new(Some(path.clone())).err().unwrap();
        assert!(is_not_utf8(&error));
        let mut buffer = Buffer::load(Some(path.clone()), encoding_rs::EUC_KR).unwrap();
        assert_eq!(buffer.text().to_string(), "안녕\n");
        assert_eq!(buffer.encoding(), encoded(encoding_rs::EUC_KR, false));
        buffer.save(path.clone(), true, true).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn utf16le_with_bom_keeps_the_bom_and_the_byte_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.txt");
        let bytes = [0xFF, 0xFE, b'h', 0, b'i', 0, b'\n', 0];
        fs::write(&path, bytes).unwrap();

        // A UTF-16 BOM is not binary, even though it has NUL bytes.
        assert!(check_text_head(&path).is_ok());
        let mut buffer = Buffer::load(Some(path.clone()), encoding_rs::UTF_16LE).unwrap();
        assert_eq!(buffer.text().to_string(), "hi\n");
        assert_eq!(buffer.encoding(), encoded(encoding_rs::UTF_16LE, true));
        buffer.set_selections(vec![Selection::cursor(2)]);
        buffer.type_text("!", Edit::Command, 10);
        buffer.save(path.clone(), true, true).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            [0xFF, 0xFE, b'h', 0, b'i', 0, b'!', 0, b'\n', 0]
        );
    }

    #[test]
    fn saving_with_an_encoding_that_cannot_hold_the_text_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain.txt");
        fs::write(&path, "old\n").unwrap();
        let mut buffer = Buffer::new(Some(path.clone())).unwrap();
        buffer.type_text("😀", Edit::Command, 10);

        let euc = encoded(encoding_rs::EUC_KR, false);
        assert!(!buffer.can_encode(euc));
        assert!(buffer.save_as(path.clone(), true, euc, true).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "old\n");
        assert!(buffer.dirty());
        assert!(buffer.encoding().is_utf8());

        // A save that succeeds keeps the new encoding.
        let utf16 = encoded(encoding_rs::UTF_16BE, true);
        buffer.save_as(path.clone(), true, utf16, true).unwrap();
        assert_eq!(buffer.encoding(), utf16);
        assert_eq!(fs::read(&path).unwrap()[..2], [0xFE, 0xFF]);
    }

    #[cfg(unix)]
    #[test]
    fn saving_through_a_symlink_updates_the_target_and_keeps_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real.txt");
        let link = dir.path().join("link.txt");
        fs::write(&target, "old\n").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let mut buffer = Buffer::new(Some(link.clone())).unwrap();
        buffer.type_text("new ", Edit::Command, 10);
        buffer.save(link.clone(), true, true).unwrap();

        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "new old\n");
        assert_eq!(buffer.path.as_deref(), Some(link.as_path()));
    }

    #[cfg(unix)]
    #[test]
    fn saving_a_hard_linked_file_writes_in_place_and_keeps_the_link_count() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        let other = dir.path().join("b.txt");
        fs::write(&path, "old\n").unwrap();
        fs::hard_link(&path, &other).unwrap();

        let mut buffer = Buffer::new(Some(path.clone())).unwrap();
        buffer.type_text("new ", Edit::Command, 10);
        buffer.save(path.clone(), true, true).unwrap();

        assert_eq!(fs::read_to_string(&other).unwrap(), "new old\n");
        assert_eq!(fs::metadata(&path).unwrap().nlink(), 2);
        assert_eq!(
            fs::metadata(&path).unwrap().ino(),
            fs::metadata(&other).unwrap().ino()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_writable_file_in_a_read_only_folder_is_saved_in_place() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("locked");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("a.txt");
        fs::write(&path, "old\n").unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();

        let mut buffer = Buffer::new(Some(path.clone())).unwrap();
        buffer.type_text("new ", Edit::Command, 10);
        let result = buffer.save(path.clone(), true, true);
        // Restore the mode first, so the temporary directory can be removed.
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        result.unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new old\n");
    }

    #[cfg(unix)]
    #[test]
    fn atomic_save_off_rewrites_the_file_in_place_and_keeps_the_inode() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "old\n").unwrap();
        let inode = fs::metadata(&path).unwrap().ino();

        let mut buffer = Buffer::new(Some(path.clone())).unwrap();
        buffer.type_text("new ", Edit::Command, 10);
        buffer.save(path.clone(), true, false).unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "new old\n");
        assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_save_on_replaces_the_file_through_a_rename() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        fs::write(&path, "old\n").unwrap();
        let inode = fs::metadata(&path).unwrap().ino();

        let mut buffer = Buffer::new(Some(path.clone())).unwrap();
        buffer.type_text("new ", Edit::Command, 10);
        buffer.save(path.clone(), true, true).unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "new old\n");
        assert_ne!(fs::metadata(&path).unwrap().ino(), inode);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_save_off_still_writes_through_a_symlink_to_its_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real.txt");
        let link = dir.path().join("link.txt");
        fs::write(&target, "old\n").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let mut buffer = Buffer::new(Some(link.clone())).unwrap();
        buffer.type_text("new ", Edit::Command, 10);
        buffer.save(link.clone(), true, false).unwrap();

        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "new old\n");
    }
}
