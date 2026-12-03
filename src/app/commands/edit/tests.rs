use super::*;
use crate::app::{NoticeLevel, commands::builtin};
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
    app.run([const { builtin("edit:copy_pos") }]);

    let expected_path = {
        let cwd = std::env::current_dir().ok();
        let canonical = file.canonicalize().unwrap();
        relative_or_absolute_path(&canonical, cwd.as_deref())
            .to_string_lossy()
            .into_owned()
    };
    let expected = format!("{expected_path}:2:3");
    assert_eq!(app.clipboard.memory.as_deref(), Some(expected.as_str()));
    let notice = app.latest_notice().expect("expected info notice");
    assert_eq!(notice.level, NoticeLevel::Info);
    assert_eq!(notice.text, format!("Copied {expected}"));

    // Also test via ^T -> ^C keybinding on an unnamed buffer.
    let mut unnamed_app = App::for_tests(Vec::new());
    unnamed_app.paste("first\nsecond");
    unnamed_app
        .buffer_mut()
        .set_selections(vec![Selection { anchor: 0, head: 5 }]);
    unnamed_app.key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
    unnamed_app.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(unnamed_app.clipboard.memory.as_deref(), Some("1:1..1:6"));
    assert_eq!(
        unnamed_app.latest_notice().map(|n| n.text.as_str()),
        Some("Copied 1:1..1:6")
    );
}
