use super::*;
use crate::app::{NoticeLevel, commands::Cmd};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::path::Path;

fn buffer_with_text(path: Option<PathBuf>, text: &str) -> Buffer {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.path = path;
    buffer.type_text(text, crate::buffer::Edit::Command, 100);
    buffer.set_selections(vec![Selection::cursor(0)]);
    buffer
}

#[test]
fn format_positions_uses_relative_path_inside_cwd_and_absolute_outside() {
    let cwd = Path::new("/workspace/project");
    let inside = buffer_with_text(
        Some(PathBuf::from("/workspace/project/src/a.txt")),
        "hello world\n",
    );
    assert_eq!(format_buffer_positions(&inside, Some(cwd)), "src/a.txt:1:1");

    let outside = buffer_with_text(Some(PathBuf::from("/other/place/b.txt")), "hello world\n");
    assert_eq!(
        format_buffer_positions(&outside, Some(cwd)),
        "/other/place/b.txt:1:1"
    );

    let unnamed = buffer_with_text(None, "hello world\n");
    assert_eq!(format_buffer_positions(&unnamed, Some(cwd)), "1:1");
}

#[test]
fn format_positions_handles_cursor_selection_reverse_selection_and_multicursor() {
    let cwd = Path::new("/repo");
    let mut buffer = buffer_with_text(
        Some(PathBuf::from("/repo/a.txt")),
        "1234567890\nline2\nline3\nline4\n1234567890\n",
    );

    // Single cursor at line 1, col 3 (offset 2).
    buffer.set_selections(vec![Selection::cursor(2)]);
    assert_eq!(format_buffer_positions(&buffer, Some(cwd)), "a.txt:1:3");

    // Non-empty selection from line 1 col 3 (offset 2) to line 5 col 10.
    let line5_col10 = buffer.text().line_to_char(4) + 9;
    buffer.set_selections(vec![Selection {
        anchor: 2,
        head: line5_col10,
    }]);
    assert_eq!(
        format_buffer_positions(&buffer, Some(cwd)),
        "a.txt:1:3..5:10"
    );

    // Reverse selection normalizes to start..end.
    buffer.set_selections(vec![Selection {
        anchor: line5_col10,
        head: 2,
    }]);
    assert_eq!(
        format_buffer_positions(&buffer, Some(cwd)),
        "a.txt:1:3..5:10"
    );

    // Multiple cursors/selections, created out of document order, formatted in document order.
    let line2_start = buffer.text().line_to_char(1);
    buffer.set_selections(vec![
        Selection {
            anchor: line2_start,
            head: line2_start + 3,
        },
        Selection::cursor(2),
    ]);
    assert_eq!(
        format_buffer_positions(&buffer, Some(cwd)),
        "a.txt:1:3,a.txt:2:1..2:4"
    );
}

#[test]
fn format_positions_counts_utf8_chars_not_bytes() {
    let cwd = Path::new("/repo");
    // "한글😀x\n" -> '한' (3 bytes, char 0), '글' (3 bytes, char 1), '😀' (4 bytes, char 2), 'x' (1 byte, char 3)
    let mut buffer = buffer_with_text(Some(PathBuf::from("/repo/u.txt")), "한글😀x\n");
    buffer.set_selections(vec![Selection { anchor: 1, head: 3 }]);
    assert_eq!(
        format_buffer_positions(&buffer, Some(cwd)),
        "u.txt:1:2..1:4"
    );

    buffer.set_selections(vec![Selection::cursor(3)]);
    assert_eq!(format_buffer_positions(&buffer, Some(cwd)), "u.txt:1:4");
}

#[test]
fn copy_pos_command_and_keybinding_copy_to_clipboard_and_notify() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("sample.txt");
    std::fs::write(&file, "alpha\nbeta\n").unwrap();

    let mut app = App::for_tests(vec![file.clone()]);
    app.buffer_mut().set_selections(vec![Selection::cursor(8)]); // line 2, col 3
    app.run([Cmd::EditCopyPos]);

    let expected_path = {
        let cwd = std::env::current_dir().ok();
        let canonical = crate::paths::canonicalize(&file).unwrap();
        relative_or_absolute_path(&canonical, cwd.as_deref())
            .to_string_lossy()
            .into_owned()
    };
    let expected = format!("{expected_path}:2:3");
    assert_eq!(app.clipboard.memory.as_deref(), Some(expected.as_str()));
    let notice = app.latest_notice().expect("expected info notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(notice.text, format!("Copied {expected}"));

    // ^T -> ^Shift+C on an unnamed buffer copies the position range.
    let mut unnamed_app = App::for_tests(Vec::new());
    unnamed_app.paste("first\nsecond");
    unnamed_app
        .buffer_mut()
        .set_selections(vec![Selection { anchor: 0, head: 5 }]);
    unnamed_app.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    unnamed_app.key(KeyEvent::new(
        KeyCode::Char('C'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    ));
    assert_eq!(unnamed_app.clipboard.memory.as_deref(), Some("1:1..1:6"));
    assert_eq!(
        unnamed_app.latest_notice().map(|n| n.text.as_str()),
        Some("Copied 1:1..1:6")
    );

    // ^T -> ^C copies the line reference instead.
    let mut line_app = App::for_tests(Vec::new());
    line_app.paste("first\nsecond");
    line_app
        .buffer_mut()
        .set_selections(vec![Selection { anchor: 0, head: 5 }]);
    line_app.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    line_app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(line_app.clipboard.memory.as_deref(), Some("1"));
    assert_eq!(
        line_app.latest_notice().map(|n| n.text.as_str()),
        Some("Copied 1")
    );
}

#[test]
fn format_lines_uses_line_or_line_range_without_columns() {
    let cwd = Path::new("/repo");
    let mut buffer = buffer_with_text(
        Some(PathBuf::from("/repo/a.md")),
        "one\ntwo\nthree\nfour\nfive\n",
    );

    // Cursor on line 2 (any column).
    buffer.set_selections(vec![Selection::cursor(5)]);
    assert_eq!(format_buffer_lines(&buffer, Some(cwd)), "a.md:2");

    // Selection from line 2 to line 4.
    let line4_mid = buffer.text().line_to_char(3) + 2;
    buffer.set_selections(vec![Selection {
        anchor: 5,
        head: line4_mid,
    }]);
    assert_eq!(format_buffer_lines(&buffer, Some(cwd)), "a.md:2-4");

    // Selection ending at column 1 of line 5 does not include line 5.
    let line5_start = buffer.text().line_to_char(4);
    buffer.set_selections(vec![Selection {
        anchor: 5,
        head: line5_start,
    }]);
    assert_eq!(format_buffer_lines(&buffer, Some(cwd)), "a.md:2-4");

    // Single-line selection collapses to one line.
    buffer.set_selections(vec![Selection { anchor: 4, head: 7 }]);
    assert_eq!(format_buffer_lines(&buffer, Some(cwd)), "a.md:2");

    // Multiple cursors on the same line are deduplicated; distinct lines are joined.
    buffer.set_selections(vec![
        Selection::cursor(0),
        Selection::cursor(1),
        Selection::cursor(4),
    ]);
    assert_eq!(format_buffer_lines(&buffer, Some(cwd)), "a.md:1,a.md:2");

    // Unnamed buffer has no path prefix.
    let unnamed = buffer_with_text(None, "x\ny\n");
    assert_eq!(format_buffer_lines(&unnamed, Some(cwd)), "1");
}
