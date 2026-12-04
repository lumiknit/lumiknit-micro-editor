use crate::{
    edit::{ChangeSet, EditBatch, Replacement, TextEdit, apply_batch},
    editing::{DetectedIndent, Editing, EditingOptions, Indentation},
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

mod comment;
mod disk;
pub mod encoding;
mod history;
mod indent;
mod lines;
mod motion;
mod pairs;
mod selection;
mod typing;
use disk::{DiskStamp, disk_stamp, read_file};
pub use disk::{DiskState, NOT_TEXT, check_text_head, is_not_utf8, not_text_error};
pub use encoding::TextEncoding;
use encoding::{decode, encode, has_utf16_bom, is_utf8, is_utf16};
use indent::detect_indent;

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
    detected_indent: Option<DetectedIndent>,
    auto_detect_indent: bool,
    options: EditingOptions,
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
        let auto_detect_indent = true;
        let options = EditingOptions::default();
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
            auto_detect_indent,
            editing: options.clone().resolve(indent, auto_detect_indent),
            options,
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
        snapshot.auto_detect_indent = self.auto_detect_indent;
        snapshot.options = self.options.clone();
        snapshot.editing = self.editing.clone();
        snapshot.encoding = self.encoding;
        snapshot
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
        let trim_final = self.editing.trim_final_newline;
        let ensure_final = self.editing.ensure_final_newline;
        let eol = self.eol().to_owned();
        if len > 0 && trim_final {
            // Every line break at the end goes, and blanks removed above do not count as text.
            let kept = self.kept_end(len, &edits, true);
            if kept < len {
                edits.retain(|(range, _)| range.start < kept);
                let value = if ensure_final {
                    eol.clone()
                } else {
                    String::new()
                };
                edits.push((kept..len, value));
            }
        }
        if len > 0 && ensure_final {
            // Blanks removed above do not count as text, so the text ends where they begin.
            let kept = self.kept_end(len, &edits, false);
            if kept > 0 && self.text.char(kept - 1) != '\n' {
                match edits.last_mut() {
                    Some((range, value)) if range.end == len => *value = eol.to_owned(),
                    _ => edits.push((len..len, eol.to_owned())),
                }
            }
        }
        // Drop edits that change nothing, so a clean file reports no change.
        edits.retain(|(range, value)| self.text.slice(range.clone()) != value.as_str());
        if edits.is_empty() {
            return None;
        }
        self.apply_format_edits(edits, undo_limit)
    }

    /// The end of the text that stays after `removed` is applied: scans back from `len` over
    /// characters inside removed ranges, and over line breaks too when `skip_breaks` is set.
    fn kept_end(&self, len: usize, removed: &[(Range<usize>, String)], skip_breaks: bool) -> usize {
        let mut end = len;
        while end > 0 {
            let pos = end - 1;
            let ch = self.text.char(pos);
            let is_removed = removed.iter().any(|(range, _)| range.contains(&pos));
            if is_removed || (skip_breaks && (ch == '\n' || ch == '\r')) {
                end = pos;
            } else {
                break;
            }
        }
        end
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

#[cfg(test)]
mod tests;
