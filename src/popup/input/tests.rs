use super::*;
use crate::keymap::{Key, Keymap, KeymapConfig};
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
    assert!(commands == [Cmd::NavDown]);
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
    assert_eq!(Cmd::AppPalette.input(), None);
    assert_eq!(Cmd::EditNewline.input(), None);
    assert_eq!(
        Cmd::EditSelectAll.input(),
        Some(InputAction::Text(TextAction::SelectAll))
    );
    assert_eq!(Cmd::NavPageDown.input(), Some(InputAction::Rows(PAGE_ROWS)));
    assert_eq!(
        Cmd::EditSelectWordLeft.input(),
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

#[test]
fn pasted_lines_are_trimmed_and_joined_without_spaces() {
    let mut input = LineInput::default();
    input.paste("  foo  \n\tbar\r\n\n baz ");
    assert_eq!(input.text(), "foobarbaz");
}

#[test]
fn single_line_paste_keeps_its_spaces() {
    let mut input = LineInput::default();
    input.paste("  a b  ");
    assert_eq!(input.text(), "  a b  ");
}
