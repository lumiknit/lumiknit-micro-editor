use super::{
    LineInput, PreviewRow, Row, Style, cut_cells, input_line, list_window, paint_input,
    paint_location, preview_rows, row_runs, wrapped_lines,
};
use crate::popup::{
    input::Motion,
    list::{LineStyles, PreviewText},
};
use crate::theme::TextStyle;

/// The text of each row, for comparing rows.
fn texts(rows: Vec<PreviewRow>) -> Vec<String> {
    rows.into_iter().map(|row| row.text).collect()
}

#[test]
fn wrapped_lines_never_starts_with_an_empty_line() {
    // A glyph wider than the width goes alone on its line, with no empty line before it.
    assert_eq!(wrapped_lines("漢字", 1, 10), vec!["漢", "字"]);
    assert_eq!(wrapped_lines("漢字", 2, 10), vec!["漢", "字"]);
    assert_eq!(wrapped_lines("abcdef", 4, 10), vec!["abcd", "ef"]);
}

#[test]
fn wrapped_lines_keeps_source_lines_and_limit() {
    assert_eq!(wrapped_lines("a\n\nb", 5, 10), vec!["a", "", "b"]);
    assert_eq!(wrapped_lines("abcdef", 2, 2), vec!["ab", "cd"]);
    assert_eq!(wrapped_lines("", 5, 10), Vec::<String>::new());
}

#[test]
fn wrapped_lines_zero_width_or_limit_is_empty() {
    assert!(wrapped_lines("abc", 0, 10).is_empty());
    assert!(wrapped_lines("abc", 5, 0).is_empty());
}

#[test]
fn input_marker_stays_at_the_edge_before_the_status() {
    let mut input = LineInput::default();
    input.set_text("éabc한글");
    input.move_to(Motion::LineStart, false);
    let line = input_line(&input, "", Some("8/9"), 10);
    let mut row = Row::default();
    let cursor = paint_input(
        &mut row,
        line.input.as_ref().unwrap(),
        line.shortcut.as_deref(),
        10,
        Style::Plain,
    );
    assert_eq!(row.plain_text(), "éabc›  8/9");
    assert_eq!(cursor, 0);
}

#[test]
fn list_window_keeps_selection_centered() {
    // 20 items, 5 rows.
    assert_eq!(list_window(0, 20, 5), 0); // top: window stays at the start
    assert_eq!(list_window(2, 20, 5), 0); // still before the centering point
    assert_eq!(list_window(10, 20, 5), 8); // middle: selection in the center row
    assert_eq!(list_window(19, 20, 5), 15); // bottom: window stops at the end
}

#[test]
fn list_window_when_list_fits() {
    assert_eq!(list_window(0, 3, 5), 0);
    assert_eq!(list_window(2, 3, 5), 0);
    assert_eq!(list_window(0, 0, 5), 0);
    assert_eq!(list_window(0, 0, 0), 0);
}

/// A preview text of `count` lines, `line 1` to `line N`, from source line `first`.
fn preview_text(first: usize, count: usize) -> PreviewText {
    let text = (first..first + count)
        .map(|n| format!("line {n}\n"))
        .collect();
    PreviewText::new(text, first, None)
}

/// The rows of a preview with the source lines of `count` lines from line 1.
fn rows_of(
    text: &PreviewText,
    target: Option<usize>,
    height: usize,
) -> (Vec<String>, Option<usize>) {
    let (rows, highlight) = preview_rows(text, target, 20, height, false);
    (texts(rows), highlight)
}

#[test]
fn location_paint_keeps_the_row_width() {
    let text = " src/a.rs:12: let x = 1;";
    for width in [0, 5, 14, text.len(), 40] {
        let mut row = Row::default();
        paint_location(&mut row, text, 10, width, Style::Reverse, Style::Plain);
        assert_eq!(row.cells, width, "width {width}");
    }
    // The body must still be drawn after the location, not swallowed by its padding.
    let mut row = Row::default();
    paint_location(&mut row, text, 10, 40, Style::Reverse, Style::Plain);
    assert!(row.plain_text().starts_with(" src/a.rs:12: let x = 1;"));
}

#[test]
fn key_hints_style_only_the_key() {
    let line = super::key_line("( ) b  parentheses");
    assert_eq!(line.text, " ( ) b  parentheses");
    // The leading space and the key `( ) b` are the location.
    assert_eq!(&line.text[..line.location], " ( ) b");
    assert_eq!(line.location_scope, Some("ui.popup.key"));
    assert_eq!(super::key_line("Esc").location, 0);
}

#[test]
fn row_runs_follow_the_wrapped_pieces_of_a_line() {
    let text = PreviewText::new("abcdef\n".into(), 1, None);
    let (rows, _) = preview_rows(&text, None, 4, 10, true);
    assert_eq!(texts(rows.clone()), vec!["abcd", "ef"]);
    let styles: LineStyles = vec![vec![(2..5, TextStyle::reversed())]];
    // The run starts in the first piece and ends in the second, which gets the rest.
    let first: Vec<_> = row_runs(&styles, &rows[0])
        .into_iter()
        .map(|r| r.0)
        .collect();
    let second: Vec<_> = row_runs(&styles, &rows[1])
        .into_iter()
        .map(|r| r.0)
        .collect();
    assert_eq!(first, vec![2..4]);
    assert_eq!(second, vec![0..1]);
}

#[test]
fn preview_without_target_starts_at_the_top() {
    let text = preview_text(1, 100);
    let (lines, highlight) = rows_of(&text, None, 3);
    assert_eq!(lines, vec!["line 1", "line 2", "line 3"]);
    assert_eq!(highlight, None);
}

#[test]
fn preview_centers_the_target_line() {
    let text = preview_text(1, 100);
    let (lines, highlight) = rows_of(&text, Some(50), 10);
    assert_eq!(lines.len(), 10);
    assert_eq!(lines[0], "line 45");
    assert_eq!(highlight, Some(5));
    assert_eq!(lines[5], "line 50");
}

#[test]
fn preview_clamps_the_window_at_the_start() {
    let text = preview_text(1, 100);
    let (lines, highlight) = rows_of(&text, Some(2), 10);
    assert_eq!(lines[0], "line 1");
    assert_eq!(highlight, Some(1));
}

#[test]
fn preview_clamps_the_window_at_the_end() {
    let text = preview_text(1, 100);
    let (lines, highlight) = rows_of(&text, Some(98), 10);
    assert_eq!(lines.len(), 10);
    assert_eq!(lines[0], "line 91");
    assert_eq!(lines[9], "line 100");
    assert_eq!(highlight, Some(7));
    assert_eq!(lines[7], "line 98");
}

#[test]
fn preview_centers_within_a_window_that_starts_later() {
    // The text starts at line 40, so the target is the eleventh row of it.
    let text = preview_text(40, 21);
    let (lines, highlight) = rows_of(&text, Some(50), 4);
    assert_eq!(lines[0], "line 48");
    assert_eq!(highlight, Some(2));
    assert_eq!(lines[2], "line 50");
}

#[test]
fn preview_target_outside_the_text_starts_at_its_top() {
    let text = preview_text(1, 5);
    let (lines, highlight) = rows_of(&text, Some(50), 3);
    assert_eq!(lines, vec!["line 1", "line 2", "line 3"]);
    assert_eq!(highlight, None);
}

#[test]
fn preview_truncates_long_lines_by_default() {
    let text = PreviewText::new("abcdefghij\nxy\n".into(), 1, None);
    assert_eq!(
        texts(preview_rows(&text, None, 4, 5, false).0),
        vec!["abcd", "xy"]
    );
}

#[test]
fn preview_wraps_long_lines_when_asked() {
    let text = PreviewText::new("abcdefghij\nxy\n".into(), 1, None);
    assert_eq!(
        texts(preview_rows(&text, None, 4, 5, true).0),
        vec!["abcd", "efgh", "ij", "xy"]
    );
}

#[test]
fn preview_highlights_the_first_wrapped_row_of_the_target() {
    let text = PreviewText::new("abcdefgh\nXY\nZ\n".into(), 1, None);
    let (rows, highlight) = preview_rows(&text, Some(2), 4, 10, true);
    assert_eq!(texts(rows), vec!["abcd", "efgh", "XY", "Z"]);
    assert_eq!(highlight, Some(2));
    // Truncated, the same target is one row.
    let (rows, highlight) = preview_rows(&text, Some(2), 4, 10, false);
    assert_eq!(texts(rows), vec!["abcd", "XY", "Z"]);
    assert_eq!(highlight, Some(1));
}

#[test]
fn preview_cut_keeps_whole_wide_glyphs() {
    assert_eq!(cut_cells("漢字abc", 3), "漢");
    assert_eq!(cut_cells("abc", 0), "");
}
