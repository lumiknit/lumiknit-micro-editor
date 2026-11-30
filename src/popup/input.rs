//! The text of a one-line input: the query of a list, the text of a prompt, and the search bar.
//!
//! [`LineInput`] holds one line with a cursor, a selection, and undo. Keys reach it through
//! the keymap. [`input_action`] says what a command does in an input, in one place, and
//! [`run_keys`] applies the commands bound to a key.

use super::TAB_WIDTH;
use crate::{
    app::commands::{Cmd, builtin},
    keymap::text_input_char,
    textutil::{
        display_width, next_grapheme_boundary, prev_grapheme_boundary, subword_left, subword_right,
        word_left, word_right,
    },
};
use crossterm::event::{KeyCode, KeyEvent};
use ropey::Rope;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// Undo steps kept for one input.
const HISTORY_LIMIT: usize = 200;
/// Rows that a page and half a page move the list selection by.
pub const PAGE_ROWS: isize = 10;
pub const HALF_PAGE_ROWS: isize = 5;

/// The text, the cursor, and the anchor, as undo and redo keep them.
type Snapshot = (String, usize, usize);

/// One line of text with a cursor and a selection. Byte offsets always fall on grapheme
/// boundaries. Edits can be undone and redone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineInput {
    text: String,
    /// The same text as `text`, for the motions, which walk ropes. Kept in step with `text`
    /// so a motion does not copy the text.
    rope: Rope,
    /// Byte offset of the cursor.
    cursor: usize,
    /// Byte offset of the other end of the selection. Equal to `cursor` when nothing is selected.
    anchor: usize,
    history: Vec<Snapshot>,
    future: Vec<Snapshot>,
    /// The last edit typed text, so the next typed text joins the same undo step.
    typing: bool,
}

impl From<&str> for LineInput {
    fn from(text: &str) -> Self {
        let mut input = Self::default();
        input.set_text(text);
        input
    }
}

/// Where a movement goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    SubwordLeft,
    SubwordRight,
    LineStart,
    /// The first non-blank character, or the start when the cursor is already there.
    SmartStart,
    LineEnd,
}

/// Something done to the text of an input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAction {
    /// Moves the cursor. With `select`, the selection grows from the anchor.
    Move {
        motion: Motion,
        select: bool,
    },
    /// Deletes the selection, or the grapheme before the cursor.
    Backspace,
    /// Deletes the selection, or the grapheme after the cursor.
    Delete,
    DeleteWordBackward,
    DeleteWordForward,
    /// Deletes from the cursor to the end and copies it.
    CutToEnd,
    SelectAll,
    Undo,
    Redo,
    /// Copies the selection, or the whole input without one.
    Copy,
    /// Copies like `Copy`, then deletes the same text.
    Cut,
    /// The app pastes the clipboard into the input.
    Paste,
}

/// What a command does in a text input. Commands carry this in their `Def`, so the registry
/// is the one table that maps commands to input behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputAction {
    Text(TextAction),
    /// Moves the list selection by this many rows. Negative is up.
    Rows(isize),
}

impl InputAction {
    /// A cursor move that leaves the selection alone.
    pub const fn move_cursor(motion: Motion) -> Self {
        Self::Text(TextAction::Move {
            motion,
            select: false,
        })
    }

    /// The same action for the selecting twin of a command: a move extends the selection.
    pub const fn selecting(self) -> Self {
        match self {
            Self::Text(TextAction::Move { motion, .. }) => Self::Text(TextAction::Move {
                motion,
                select: true,
            }),
            other => other,
        }
    }
}

/// The result of one key: what changed, what to copy or paste, and how far a list moves.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Keyed {
    /// The text changed.
    pub changed: bool,
    /// Text for the clipboard.
    pub copied: Option<String>,
    /// The app should paste the clipboard into the input.
    pub paste: bool,
    /// Rows the list selection moves by. Negative is up.
    pub rows: isize,
}

impl Keyed {
    fn merge(&mut self, other: Keyed) {
        self.changed |= other.changed;
        if other.copied.is_some() {
            self.copied = other.copied;
        }
        self.paste |= other.paste;
    }
}

/// Applies the commands bound to a key to `input`, by what each command's `input` says.
/// `bound` is `None` when the key has no binding: then a typed character is inserted, and
/// Backspace and Delete run their commands.
pub fn run_keys(input: &mut LineInput, bound: Option<&[Cmd]>, event: &KeyEvent) -> Keyed {
    let Some(commands) = bound else {
        return fallback(input, event);
    };
    let mut keyed = Keyed::default();
    for &cmd in commands {
        match cmd.input() {
            Some(InputAction::Text(action)) => keyed.merge(input.apply(action)),
            Some(InputAction::Rows(rows)) => keyed.rows += rows,
            None => {}
        }
    }
    keyed
}

/// Keys with no binding: typed text inserts, and Backspace and Delete run their commands.
fn fallback(input: &mut LineInput, event: &KeyEvent) -> Keyed {
    let command = match event.code {
        KeyCode::Backspace => const { builtin("edit:backspace") },
        KeyCode::Delete => const { builtin("edit:delete") },
        _ => {
            let changed = match text_input_char(event) {
                Some(ch) => input.insert(ch.encode_utf8(&mut [0; 4])),
                None => false,
            };
            return Keyed {
                changed,
                ..Keyed::default()
            };
        }
    };
    run_keys(input, Some(&[command]), event)
}

/// The visible part of an input: the text that fits in some cells, scrolled so the cursor
/// shows. The selection is split into its own part, so it can be drawn in reverse.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub before: String,
    pub selected: String,
    pub after: String,
    pub more_before: bool,
    pub more_after: bool,
    /// Cells from the left edge of the view to the cursor.
    pub cursor: usize,
}

fn clean(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_control()).collect()
}

impl LineInput {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Byte range of the selection. Empty when nothing is selected.
    pub fn selection(&self) -> Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.cursor
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    /// Replaces the text and puts the cursor at its end. The history is dropped.
    pub fn set_text(&mut self, text: &str) {
        self.text = clean(text);
        self.rope = Rope::from_str(&self.text);
        self.cursor = self.text.len();
        self.anchor = self.cursor;
        self.history.clear();
        self.future.clear();
        self.typing = false;
    }

    /// Replaces the selection with `text`. Control characters are dropped. Returns whether
    /// the text changed.
    pub fn insert(&mut self, text: &str) -> bool {
        let text = clean(text);
        self.edit(self.selection(), &text, true)
    }

    /// Replaces `range` with `with`. Typed text joins the undo step of the text typed before
    /// it. Returns whether the text changed.
    fn edit(&mut self, range: Range<usize>, with: &str, typing: bool) -> bool {
        if range.is_empty() && with.is_empty() {
            return false;
        }
        if !(typing && self.typing) {
            let state = self.state();
            self.history.push(state);
            if self.history.len() > HISTORY_LIMIT {
                self.history.remove(0);
            }
        }
        self.future.clear();
        let chars = self.rope.byte_to_char(range.start)..self.rope.byte_to_char(range.end);
        if !chars.is_empty() {
            self.rope.remove(chars.clone());
        }
        if !with.is_empty() {
            self.rope.insert(chars.start, with);
        }
        self.text.replace_range(range.clone(), with);
        self.cursor = range.start + with.len();
        self.anchor = self.cursor;
        self.typing = typing;
        true
    }

    /// Moves the cursor. With `select`, the selection grows from the anchor. Without it, the
    /// selection goes. Left and right with a selection go to its near end.
    pub fn move_to(&mut self, motion: Motion, select: bool) {
        self.typing = false;
        if !select && self.has_selection() && matches!(motion, Motion::Left | Motion::Right) {
            let selection = self.selection();
            let target = if motion == Motion::Left {
                selection.start
            } else {
                selection.end
            };
            self.cursor = target;
            self.anchor = target;
            return;
        }
        self.cursor = self.target(motion);
        if !select {
            self.anchor = self.cursor;
        }
    }

    /// Byte offset that `motion` reaches from the cursor.
    fn target(&self, motion: Motion) -> usize {
        let rope = &self.rope;
        let index = rope.byte_to_char(self.cursor);
        let chars = match motion {
            Motion::Left => prev_grapheme_boundary(rope.slice(..), index),
            Motion::Right => next_grapheme_boundary(rope.slice(..), index),
            Motion::WordLeft => word_left(rope, index),
            Motion::WordRight => word_right(rope, index),
            Motion::SubwordLeft => subword_left(rope, index),
            Motion::SubwordRight => subword_right(rope, index),
            Motion::LineStart => 0,
            Motion::SmartStart => {
                let first = self
                    .text
                    .chars()
                    .take_while(|ch| ch.is_whitespace())
                    .count();
                if index == first { 0 } else { first }
            }
            Motion::LineEnd => rope.len_chars(),
        };
        rope.char_to_byte(chars)
    }

    /// Deletes the selection, or the text from the cursor to where `motion` goes.
    fn delete_motion(&mut self, motion: Motion) -> bool {
        let range = if self.has_selection() {
            self.selection()
        } else {
            let target = self.target(motion);
            target.min(self.cursor)..target.max(self.cursor)
        };
        self.edit(range, "", false)
    }

    /// The selection, or the whole text without one. `None` when the text is empty.
    fn copy_text(&self) -> Option<String> {
        if self.text.is_empty() {
            return None;
        }
        Some(if self.has_selection() {
            self.selected_text().to_owned()
        } else {
            self.text.clone()
        })
    }

    fn state(&self) -> Snapshot {
        (self.text.clone(), self.cursor, self.anchor)
    }

    fn restore(&mut self, (text, cursor, anchor): Snapshot) {
        self.rope = Rope::from_str(&text);
        self.text = text;
        self.cursor = cursor;
        self.anchor = anchor;
        self.typing = false;
    }

    fn undo(&mut self) -> bool {
        let Some(state) = self.history.pop() else {
            return false;
        };
        let current = self.state();
        self.future.push(current);
        self.restore(state);
        true
    }

    fn redo(&mut self) -> bool {
        let Some(state) = self.future.pop() else {
            return false;
        };
        let current = self.state();
        self.history.push(current);
        self.restore(state);
        true
    }

    /// Runs one text action.
    pub fn apply(&mut self, action: TextAction) -> Keyed {
        let mut keyed = Keyed::default();
        match action {
            TextAction::Move { motion, select } => self.move_to(motion, select),
            TextAction::Backspace => keyed.changed = self.delete_motion(Motion::Left),
            TextAction::Delete => keyed.changed = self.delete_motion(Motion::Right),
            TextAction::DeleteWordBackward => {
                keyed.changed = self.delete_motion(Motion::WordLeft);
            }
            TextAction::DeleteWordForward => {
                keyed.changed = self.delete_motion(Motion::WordRight);
            }
            TextAction::CutToEnd => {
                let range = self.cursor..self.text.len();
                let removed = self.text[range.clone()].to_owned();
                keyed.changed = self.edit(range, "", false);
                if keyed.changed {
                    keyed.copied = Some(removed);
                }
            }
            TextAction::SelectAll => {
                self.typing = false;
                self.anchor = 0;
                self.cursor = self.text.len();
            }
            TextAction::Undo => keyed.changed = self.undo(),
            TextAction::Redo => keyed.changed = self.redo(),
            TextAction::Copy => keyed.copied = self.copy_text(),
            TextAction::Cut => {
                keyed.copied = self.copy_text();
                if keyed.copied.is_some() {
                    let range = if self.has_selection() {
                        self.selection()
                    } else {
                        0..self.text.len()
                    };
                    keyed.changed = self.edit(range, "", false);
                }
            }
            TextAction::Paste => keyed.paste = true,
        }
        keyed
    }

    /// The part of the text that fits in `width` cells. The view scrolls so the cursor stays
    /// inside it, with one cell left after the text for the cursor itself.
    pub fn view(&self, width: usize) -> View {
        let mut room = width;
        let mut more_before = false;
        let mut more_after = false;
        let window = loop {
            let window = self.window(room);
            if room <= 1 {
                break window;
            }
            // Reserve a cell per marker and refit the text, keeping the cursor visible.
            if window.start > 0 && !more_before {
                more_before = true;
            } else if window.end < self.text.len() && !more_after {
                more_after = true;
            } else {
                break window;
            }
            room -= 1;
        };
        let (start, end) = (window.start, window.end);
        let selection = self.selection();
        let split_start = selection.start.clamp(start, end);
        let split_end = selection.end.clamp(start, end);
        View {
            before: self.text[start..split_start].to_owned(),
            selected: self.text[split_start..split_end].to_owned(),
            after: self.text[split_end..end].to_owned(),
            more_before,
            more_after: more_after && end < self.text.len(),
            cursor: usize::from(more_before)
                + display_width(&self.text[start..self.cursor], TAB_WIDTH),
        }
    }

    fn window(&self, width: usize) -> Range<usize> {
        let room = width.saturating_sub(1);
        let mut start = self.cursor;
        let mut used = 0;
        for (offset, glyph) in self.text[..self.cursor].grapheme_indices(true).rev() {
            let size = display_width(glyph, TAB_WIDTH);
            if used + size > room {
                break;
            }
            used += size;
            start = offset;
        }
        let mut end = start;
        let mut used = 0;
        for (offset, glyph) in self.text[start..].grapheme_indices(true) {
            let size = display_width(glyph, TAB_WIDTH);
            if used + size > width {
                break;
            }
            used += size;
            end = start + offset + glyph.len();
        }
        start..end
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::commands::find,
        keymap::{Key, Keymap, KeymapConfig},
    };
    use crossterm::event::KeyModifiers;

    fn motion(input: &mut LineInput, motion: Motion, select: bool) {
        input.apply(TextAction::Move { motion, select });
    }

    #[test]
    fn typed_characters_undo_as_one_step_and_redo_restores_them() {
        let mut input = LineInput::default();
        input.insert("a");
        input.insert("b");
        input.insert("c");
        assert_eq!(input.text(), "abc");
        assert!(input.apply(TextAction::Undo).changed);
        assert_eq!(input.text(), "");
        assert!(input.apply(TextAction::Redo).changed);
        assert_eq!(input.text(), "abc");
    }

    #[test]
    fn a_cursor_move_splits_the_undo_step() {
        let mut input = LineInput::default();
        input.insert("a");
        motion(&mut input, Motion::Left, false);
        input.insert("b");
        assert_eq!(input.text(), "ba");
        input.apply(TextAction::Undo);
        assert_eq!(input.text(), "a");
        input.apply(TextAction::Undo);
        assert_eq!(input.text(), "");
    }

    #[test]
    fn backspace_removes_a_whole_grapheme() {
        // `e` plus a combining accent is one grapheme of two chars.
        let mut input = LineInput::from("e\u{301}x");
        input.apply(TextAction::Backspace);
        assert_eq!(input.text(), "e\u{301}");
        input.apply(TextAction::Backspace);
        assert_eq!(input.text(), "");
        assert!(!input.apply(TextAction::Backspace).changed);
    }

    #[test]
    fn typing_replaces_the_selection() {
        let mut input = LineInput::from("hello world");
        motion(&mut input, Motion::LineStart, false);
        motion(&mut input, Motion::WordRight, true);
        assert_eq!(input.selection(), 0..6);
        assert_eq!(input.selected_text(), "hello ");
        input.insert("bye ");
        assert_eq!(input.text(), "bye world");
        assert_eq!(input.cursor, 4);
    }

    #[test]
    fn word_and_subword_motions_stop_at_word_edges() {
        let mut input = LineInput::from("fooBar baz");
        motion(&mut input, Motion::WordLeft, false);
        assert_eq!(input.cursor, 7);
        motion(&mut input, Motion::WordLeft, false);
        assert_eq!(input.cursor, 0);
        motion(&mut input, Motion::SubwordRight, false);
        assert_eq!(input.cursor, 3);
        motion(&mut input, Motion::LineEnd, false);
        motion(&mut input, Motion::SubwordLeft, false);
        assert_eq!(input.cursor, 7);
        motion(&mut input, Motion::SubwordLeft, false);
        assert_eq!(input.cursor, 3);
    }

    #[test]
    fn left_with_a_selection_goes_to_its_start() {
        let mut input = LineInput::from("abcdef");
        motion(&mut input, Motion::LineStart, false);
        motion(&mut input, Motion::Right, true);
        motion(&mut input, Motion::Right, true);
        assert_eq!(input.selection(), 0..2);
        motion(&mut input, Motion::Left, false);
        assert_eq!((input.cursor, input.has_selection()), (0, false));
    }

    #[test]
    fn smart_start_toggles_between_indent_and_column_zero() {
        let mut input = LineInput::from("  ab");
        motion(&mut input, Motion::SmartStart, false);
        assert_eq!(input.cursor, 2);
        motion(&mut input, Motion::SmartStart, false);
        assert_eq!(input.cursor, 0);
    }

    #[test]
    fn copy_and_cut_use_the_whole_input_without_a_selection() {
        let mut input = LineInput::from("abc");
        assert_eq!(input.apply(TextAction::Copy).copied.as_deref(), Some("abc"));
        let cut = input.apply(TextAction::Cut);
        assert_eq!(cut.copied.as_deref(), Some("abc"));
        assert!(cut.changed);
        assert_eq!(input.text(), "");
        assert!(input.apply(TextAction::Paste).paste);
    }

    #[test]
    fn cut_selection_then_paste_replaces_it() {
        let mut input = LineInput::from("abcdef");
        motion(&mut input, Motion::LineStart, false);
        motion(&mut input, Motion::Right, true);
        motion(&mut input, Motion::Right, true);
        let cut = input.apply(TextAction::Cut);
        assert_eq!(cut.copied.as_deref(), Some("ab"));
        assert_eq!(input.text(), "cdef");
        input.insert("XY");
        assert_eq!(input.text(), "XYcdef");
    }

    #[test]
    fn cut_to_end_removes_from_the_cursor() {
        let mut input = LineInput::from("hello world");
        motion(&mut input, Motion::LineStart, false);
        for _ in 0..5 {
            motion(&mut input, Motion::Right, false);
        }
        let cut = input.apply(TextAction::CutToEnd);
        assert_eq!(cut.copied.as_deref(), Some(" world"));
        assert_eq!(input.text(), "hello");
    }

    #[test]
    fn select_all_covers_the_text() {
        let mut input = LineInput::from("abc");
        input.apply(TextAction::SelectAll);
        assert_eq!(input.selection(), 0..3);
        assert_eq!(input.selected_text(), "abc");
    }

    #[test]
    fn view_scrolls_to_keep_the_cursor_visible() {
        let input = LineInput::from("abcdefghij");
        let view = input.view(4);
        assert_eq!(view.before, "ij");
        assert_eq!(view.after, "");
        assert_eq!(view.cursor, 3);
        assert!(view.more_before);
        assert!(!view.more_after);
    }

    #[test]
    fn view_marks_only_the_edges_with_hidden_text() {
        let mut input = LineInput::from("abcdefghij");
        motion(&mut input, Motion::LineStart, false);
        let view = input.view(5);
        assert!(!view.more_before);
        assert!(view.more_after);
        assert_eq!((view.after.as_str(), view.cursor), ("abcd", 0));

        for _ in 0..6 {
            motion(&mut input, Motion::Right, false);
        }
        let view = input.view(5);
        assert!(view.more_before && view.more_after);
        assert_eq!(
            (view.before.as_str(), view.after.as_str(), view.cursor),
            ("ef", "g", 3)
        );

        let view = input.view(12);
        assert!(!view.more_before && !view.more_after);
        assert_eq!(
            (view.before.as_str(), view.after.as_str()),
            ("abcdef", "ghij")
        );
    }

    #[test]
    fn view_splits_the_selection_inside_the_window() {
        let mut input = LineInput::from("abcdef");
        motion(&mut input, Motion::LineStart, false);
        for _ in 0..3 {
            motion(&mut input, Motion::Right, true);
        }
        let view = input.view(10);
        assert_eq!(view.before, "");
        assert_eq!(view.selected, "abc");
        assert_eq!(view.after, "def");
        assert_eq!(view.cursor, 3);
    }

    fn keymap() -> Keymap {
        let config: KeymapConfig = toml::from_str("mount = [\"core\", \"alty\"]").unwrap();
        Keymap::compile(&config).unwrap()
    }

    /// The commands the keymap binds to `event`, as the popup sees them.
    fn bound(keymap: &Keymap, event: KeyEvent) -> Option<Vec<Cmd>> {
        let prefix = keymap.advance(None, Key::from(event))?;
        Some(prefix.action(false)?.commands().to_vec())
    }

    #[test]
    fn alt_j_moves_the_list_and_shift_left_selects_in_the_input() {
        let keymap = keymap();
        let alt_j = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::ALT);
        let commands = bound(&keymap, alt_j).unwrap();
        assert!(commands == [find("nav:down").unwrap()]);
        assert_eq!(commands[0].input(), Some(InputAction::Rows(1)));

        let mut input = LineInput::from("abc");
        let shift_left = KeyEvent::new(KeyCode::Left, KeyModifiers::SHIFT);
        let commands = bound(&keymap, shift_left);
        let keyed = run_keys(&mut input, commands.as_deref(), &shift_left);
        assert_eq!(keyed.rows, 0);
        assert_eq!(input.selection(), 2..3);

        let keyed = run_keys(&mut input, bound(&keymap, alt_j).as_deref(), &alt_j);
        assert_eq!(keyed.rows, 1);
        assert_eq!(input.selection(), 2..3);
    }

    #[test]
    fn unbound_keys_type_and_backspace_deletes() {
        let mut input = LineInput::from("ab");
        let typed = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE);
        assert!(run_keys(&mut input, None, &typed).changed);
        assert_eq!(input.text(), "abc");
        let backspace = KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE);
        assert!(run_keys(&mut input, None, &backspace).changed);
        assert_eq!(input.text(), "ab");
    }

    #[test]
    fn commands_the_input_does_not_use_have_no_input_action() {
        assert_eq!(find("app:palette").unwrap().input(), None);
        assert_eq!(find("edit:newline").unwrap().input(), None);
        assert_eq!(
            find("edit:select_all").unwrap().input(),
            Some(InputAction::Text(TextAction::SelectAll))
        );
        assert_eq!(
            find("nav:page_down").unwrap().input(),
            Some(InputAction::Rows(PAGE_ROWS))
        );
        assert_eq!(
            find("edit:select_word_left").unwrap().input(),
            Some(InputAction::Text(TextAction::Move {
                motion: Motion::WordLeft,
                select: true
            }))
        );
    }

    #[test]
    fn unbound_backspace_runs_the_registry_command() {
        let mut input = LineInput::from("ab");
        let backspace = KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE);
        assert!(run_keys(&mut input, None, &backspace).changed);
        assert_eq!(input.text(), "a");
    }
}
