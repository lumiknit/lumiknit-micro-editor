use super::*;
use crate::{
    app::{List, Popup},
    config::StatusItem,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

fn key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
    app.key(KeyEvent::new(code, modifiers));
}

/// A `ctrl+t` window command: split, focus, close, and the rest.
#[test]
fn spaces_and_tabs_show_as_marks_only_inside_selections() {
    let mut app = App::for_tests(vec![]);
    app.paste("a b\tc");
    key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
    let row_text = |app: &mut App| {
        let frame = Frame::build(app, 40, 5, None);
        let pane = frame.panes[0].as_ref().unwrap();
        pane.body[pane.viewport.rows[0].screen_row]
            .as_ref()
            .unwrap()
            .paint
            .plain_text()
    };
    assert!(row_text(&mut app).contains("a·b→c"));
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    let plain = row_text(&mut app);
    assert!(plain.contains("a b") && !plain.contains('·') && !plain.contains('→'));
}

/// The finder's bottom border shows whether hidden files are listed, and ctrl+. flips it.
#[test]
fn finder_footer_shows_the_hidden_toggle_state() {
    let mut app = App::for_tests(vec![]);
    key(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);
    let footer = |app: &mut App| {
        let frame = Frame::build(app, 80, 20, None);
        let overlay = frame.popup.unwrap();
        let texts: Vec<String> = overlay
            .rows
            .iter()
            .map(|row| row.paint.plain_text())
            .collect();
        texts.into_iter().last().unwrap_or_default()
    };
    assert!(footer(&mut app).contains("hidden: off · ctrl+."));
    key(&mut app, KeyCode::Char('.'), KeyModifiers::CONTROL);
    assert!(footer(&mut app).contains("hidden: on · ctrl+."));
}

/// Waits for the background diffs to finish, so the next frame shows their result.
fn settle_git(app: &mut App) {
    for _ in 0..500 {
        app.poll_git();
        if !app.git_active() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("background diff did not finish");
}

fn pane_key(app: &mut App, ch: char) {
    key(app, KeyCode::Char('t'), KeyModifiers::CONTROL);
    key(app, KeyCode::Char(ch), KeyModifiers::NONE);
}

#[test]
fn completion_stays_next_to_cursor_and_move_keys_select_candidates() {
    let mut app = App::for_tests(vec![]);
    app.paste("alpha\nalpine\nal\n");
    key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    key(&mut app, KeyCode::End, KeyModifiers::NONE);
    key(&mut app, KeyCode::Char('p'), KeyModifiers::NONE);
    let frame = Frame::build(&mut app, 80, 10, None);
    let cursor = frame.cursor.unwrap();
    let popup = frame.popup.unwrap();
    assert_eq!((popup.rect.x, popup.rect.y), (cursor.0, cursor.1 + 1));
    // `[autocomplete] border = true` (default) adds frame edges as the first and last rows.
    let last = popup.rows.len() - 1;
    assert!(
        popup
            .rows
            .iter()
            .enumerate()
            .all(|(index, row)| { row.menu_index.is_some() || index == 0 || index == last })
    );
    assert!(
        popup.rows[1..last]
            .iter()
            .all(|row| row.menu_index.is_some())
    );

    let frame = Frame::build(&mut app, 80, 5, None);
    let cursor = frame.cursor.unwrap();
    let popup = frame.popup.unwrap();
    assert_eq!(popup.rect.y + popup.rect.height, cursor.1);
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(app.buffer().text().line(2), "alpine\n");
}

#[test]
fn notices_and_the_cursor_diagnostic_stack_at_the_top_right() {
    // A named buffer is eligible for diagnostics.
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("diag.rs");
    std::fs::write(&file, "alpha\nbeta\n").unwrap();
    let mut app = App::for_tests(vec![file]);
    key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
    app.set_diagnostics_for_tests(vec![crate::lsp::Diagnostic {
        range: 0..5,
        severity: crate::lsp::Severity::Error,
        message: "mismatched types, expected a string literal in this expression".into(),
    }]);
    // Ctrl+G then Tab is an unknown key sequence, which leaves a notice.
    key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
    key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    let frame = Frame::build(&mut app, 80, 12, None);
    let overlay = frame.popup.unwrap();
    // Both blocks sit at the right edge, and the notice is above the diagnostic.
    assert_eq!(
        (overlay.rect.x + overlay.rect.width, overlay.rect.y),
        (80, 0)
    );
    let texts: Vec<String> = overlay
        .rows
        .iter()
        .map(|row| row.paint.plain_text())
        .collect();
    let notice = texts
        .iter()
        .position(|text| text.contains("Unknown key sequence"));
    let diagnostic = texts.iter().position(|text| text.contains("mismatched"));
    assert!(matches!((notice, diagnostic), (Some(n), Some(d)) if n < d));
    // Each row spans the full box, so the blocks are right-aligned in it.
    let width = usize::from(overlay.rect.width);
    assert!(texts.iter().all(|text| text.chars().count() == width));
    assert!(texts[diagnostic.unwrap()].starts_with(' '));
}

#[test]
fn undefined_followup_is_consumed_and_shows_a_non_modal_notice() {
    let mut app = App::for_tests(vec![]);
    app.paste("text");
    key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
    assert!(matches!(&app.popup, Some(Popup::Keys(keys)) if keys.title.ends_with("⌃G")));
    key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(app.buffer().text().to_string(), "text");
    assert!(app.popup.is_none());
    assert_eq!(
        app.notices().back().map(|notice| notice.text.as_str()),
        Some("Unknown key sequence · ⌃G Tab")
    );
    let frame = Frame::build(&mut app, 80, 12, None);
    let notice = frame.popup.as_ref().unwrap();
    assert_eq!(notice.rect.y, 0);
    assert_eq!(notice.rect.x + notice.rect.width, 80);
    assert!(frame.overlay_input.is_none());
    key(&mut app, KeyCode::Char('!'), KeyModifiers::NONE);
    assert_eq!(app.buffer().text().to_string(), "text!");
}

#[test]
fn prefix_esc_cancels_silently_and_backspace_is_an_unknown_key() {
    let mut app = App::for_tests(vec![]);
    app.paste("text");
    key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(app.popup.is_none());
    assert!(app.notices().is_empty());
    assert_eq!(app.buffer().text().to_string(), "text");
    key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
    key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(
        app.notices().back().map(|notice| notice.text.as_str()),
        Some("Unknown key sequence · ⌃G Backspace")
    );
}

#[test]
fn goto_line_prompt_moves_to_the_typed_line() {
    let mut app = App::for_tests(vec![]);
    app.paste("one\ntwo\nthree\n");
    key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
    key(&mut app, KeyCode::Char('g'), KeyModifiers::NONE);
    assert!(matches!(&app.popup, Some(Popup::Prompt(_))));
    key(&mut app, KeyCode::Char('3'), KeyModifiers::NONE);
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.popup.is_none());
    let buffer = app.buffer();
    assert_eq!(buffer.text().char_to_line(buffer.selections()[0].head), 2);
}

#[test]
fn find_navigates_matches_without_shifting_the_gutter() {
    let mut app = App::for_tests(vec![]);
    app.paste(&format!("match\n{}match", "line\n".repeat(10)));
    key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
    let initial = Frame::build(&mut app, 80, 11, None);
    let geometry = initial.panes[0].as_ref().unwrap().geometry;
    key(&mut app, KeyCode::Char('f'), KeyModifiers::CONTROL);
    app.paste("match");
    let searching = Frame::build(&mut app, 80, 11, Some(&initial));
    assert!(searching.panes[0].as_ref().unwrap().geometry == geometry);
    let initial_pane = initial.panes[0].as_ref().unwrap();
    let searching_pane = searching.panes[0].as_ref().unwrap();
    assert_eq!(initial_pane.body.len(), searching_pane.body.len());
    let overlay = searching.popup.as_ref().unwrap();
    assert_eq!(overlay.rect.x + overlay.rect.width, 80);
    assert_eq!(overlay.rect.y + overlay.rect.height, 10);
    assert_eq!(overlay.rows.len(), 3);
    assert!(overlay.rows[1].paint.plain_text().starts_with("│match"));
    assert!(overlay.rows[2].paint.plain_text().contains("Esc Done"));
    let (x, y) = overlay.cursor.unwrap();
    assert_eq!(searching.cursor, Some((x, y)));
    assert!(matches!(
        searching.hit_at(x, y).unwrap().target,
        HitTarget::Search
    ));
    assert!(matches!(
        searching.hit_at(0, y).unwrap().target,
        HitTarget::Editor(_)
    ));
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(app.search.as_ref().unwrap().counts(), (2, 2));
    key(&mut app, KeyCode::Enter, KeyModifiers::SHIFT);
    assert_eq!(app.search.as_ref().unwrap().counts(), (1, 2));
    key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(app.search.is_none());
    // Esc selects the current match, which is the last "match" on line 11.
    let start = app.buffer().text().line_to_char(11);
    assert_eq!(app.buffer().selections()[0].anchor, start);
    assert_eq!(app.buffer().selections()[0].head, start + 5);
    assert!(app.buffer().has_selection());
}

#[test]
fn scroll_thumbs_appear_on_movement_and_expire() {
    let mut app = App::for_tests(vec![]);
    app.paste(&"line\n".repeat(80));
    key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
    let initial = Frame::build(&mut app, 80, 12, None);
    assert!(initial.panes[0].as_ref().unwrap().scroll_rows.is_empty());
    key(&mut app, KeyCode::End, KeyModifiers::CONTROL);
    let mut scrolled = Frame::build(&mut app, 80, 12, Some(&initial));
    let pane = scrolled.panes[0].as_mut().unwrap();
    assert!(!pane.scroll_rows.is_empty());
    pane.scroll_until = Some(Instant::now());
    let expired = Frame::build(&mut app, 80, 12, Some(&scrolled));
    assert!(expired.panes[0].as_ref().unwrap().scroll_rows.is_empty());

    key(&mut app, KeyCode::F(1), KeyModifiers::NONE);
    let initial = Frame::build(&mut app, 80, 12, None);
    for _ in 0..12 {
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    }
    let mut scrolled = Frame::build(&mut app, 80, 12, Some(&initial));
    assert!(scrolled.popup_scroll_until.is_some());
    scrolled.popup_scroll_until = Some(Instant::now());
    let expired = Frame::build(&mut app, 80, 12, Some(&scrolled));
    assert!(expired.popup_scroll_until.is_none());
}

fn mouse(app: &mut App, frame: &Frame, kind: MouseEventKind, column: u16, row: u16) {
    app.mouse(
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        },
        frame.hit_at(column, row),
    );
}

#[test]
fn split_keeps_cursor_state_and_does_not_scroll_the_other_pane() {
    let mut app = App::for_tests(vec![]);
    app.paste(&"sample row\n".repeat(30));
    key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
    pane_key(&mut app, '3');
    let frame = Frame::build(&mut app, 81, 12, None);
    let left = frame.panes[0].as_ref().unwrap();
    let right = frame.panes[1].as_ref().unwrap();
    assert_eq!(left.rect.height, 12);
    assert_eq!(right.rect.height, 12);
    mouse(
        &mut app,
        &frame,
        MouseEventKind::Down(MouseButton::Left),
        right.rect.x + 6,
        2,
    );
    let right_caret = app.buffer().selections()[0].head;
    assert!(right_caret > 0);
    mouse(
        &mut app,
        &frame,
        MouseEventKind::ScrollDown,
        right.rect.x + 6,
        2,
    );
    let frame = Frame::build(&mut app, 81, 12, Some(&frame));
    assert_eq!(
        frame.panes[0].as_ref().unwrap().viewport.rows[0].index.line,
        0
    );
    assert_eq!(
        frame.panes[1].as_ref().unwrap().viewport.rows[0].index.line,
        3
    );
    pane_key(&mut app, 'o');
    assert_eq!(app.buffer().selections()[0].head, 0);
    app.paste("!");
    pane_key(&mut app, 'o');
    assert_eq!(app.buffer().selections()[0].head, right_caret + 1);
}

#[test]
fn saved_diff_aligns_both_orientations_and_keeps_its_baseline_read_only() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("sample");
    let unchanged = (0..18).map(|line| format!("{line}\n")).collect::<String>();
    std::fs::write(&file, format!("start\n{unchanged}")).unwrap();
    let mut app = App::for_tests(vec![file.clone()]);
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    app.paste("inserted\n");
    pane_key(&mut app, 'v');
    settle_git(&mut app);
    let frame = Frame::build(&mut app, 73, 11, None);
    assert!(matches!(
        frame.hit_at(8, 1).unwrap().target,
        HitTarget::Editor(None)
    ));
    let left = frame.panes[0].as_ref().unwrap();
    let right = frame.panes[1].as_ref().unwrap();
    assert_eq!(left.viewport.rows[1].screen_row, 2);
    assert_eq!(right.viewport.rows[2].screen_row, 2);
    mouse(&mut app, &frame, MouseEventKind::ScrollDown, 8, 2);
    let frame = Frame::build(&mut app, 73, 11, Some(&frame));
    assert_eq!(
        frame.panes[0].as_ref().unwrap().viewport.rows[0].index.line,
        2
    );
    assert_eq!(
        frame.panes[1].as_ref().unwrap().viewport.rows[0].index.line,
        3
    );

    pane_key(&mut app, '2');
    let frame = Frame::build(&mut app, 73, 11, Some(&frame));
    let lower = frame.panes[1].as_ref().unwrap();
    assert_eq!(lower.rect.y, 5);
    assert_eq!(lower.viewport.rows[0].index.line, 3);
    assert!(matches!(
        frame.hit_at(8, 4).unwrap().target,
        HitTarget::Status(_)
    ));
    assert!(matches!(
        frame.hit_at(8, 10).unwrap().target,
        HitTarget::Status(_)
    ));
    pane_key(&mut app, 'o');
    app.paste("read-only");
    assert!(!app.buffer().text().to_string().contains("read-only"));
    pane_key(&mut app, 'o');
    key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
    assert_eq!(app.pane_buffer(0).text(), app.pane_buffer(1).text());
    assert!(std::fs::read_to_string(file).unwrap().contains("inserted"));
}

#[test]
fn popup_dismissal_and_status_actions_use_the_pane_under_the_pointer() {
    let mut app = App::for_tests(vec![]);
    pane_key(&mut app, '2');
    let frame = Frame::build(&mut app, 80, 19, None);
    let status = frame.panes[1].as_ref().unwrap();
    let (position, _) = status
        .status_hits
        .iter()
        .find(|(_, item)| matches!(item, StatusItem::Pos))
        .unwrap();
    let status_y = status.rect.y + status.rect.height - 1;
    mouse(
        &mut app,
        &frame,
        MouseEventKind::Down(MouseButton::Left),
        position.start as u16,
        status_y,
    );
    assert_eq!(app.active_pane(), 1);
    // The position item runs `nav:goto_line`, which asks for a line.
    assert!(matches!(
        app.popup,
        Some(Popup::Prompt(crate::app::Prompt {
            kind: crate::app::PromptKind::GotoLine,
            ..
        }))
    ));
    let frame = Frame::build(&mut app, 80, 19, Some(&frame));
    mouse(
        &mut app,
        &frame,
        MouseEventKind::Down(MouseButton::Left),
        0,
        0,
    );
    assert!(app.popup.is_none());
    assert_eq!(app.active_pane(), 1);

    let frame = Frame::build(&mut app, 80, 19, Some(&frame));
    mouse(
        &mut app,
        &frame,
        MouseEventKind::Down(MouseButton::Left),
        0,
        8,
    );
    assert_eq!(app.active_pane(), 0);
    assert!(matches!(
        &app.popup,
        Some(Popup::List(List { title, .. })) if title == "Switch buffer"
    ));
    let frame = Frame::build(&mut app, 80, 19, Some(&frame));
    let popup = frame.popup.as_ref().unwrap();
    let item = popup
        .rows
        .iter()
        .position(|row| row.menu_index == Some(0))
        .unwrap();
    mouse(
        &mut app,
        &frame,
        MouseEventKind::Down(MouseButton::Left),
        popup.rect.x,
        popup.rect.y + item as u16,
    );
    assert!(app.popup.is_none());
}

#[test]
fn whitespace_inside_a_selection_keeps_the_selection_style() {
    let mut app = App::for_tests(vec![]);
    app.paste("a b\tc");
    key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
    for _ in 0..5 {
        key(&mut app, KeyCode::Right, KeyModifiers::SHIFT);
    }
    let frame = Frame::build(&mut app, 80, 6, None);
    let spans = frame.panes[0].as_ref().unwrap().row(0).styled_spans();
    // The marks are drawn in the selection style, so the whole selected run is one span.
    // A whitespace color on the marks would split it.
    assert!(
        spans
            .iter()
            .any(|(text, style)| text.ends_with("a·b→c") && *style == Style::Reverse),
        "{spans:?}"
    );
}

/// Rows below the last line show `~` in the leftmost gutter column, and stay blank in
/// the text area.
#[test]
fn rows_below_the_last_line_show_a_tilde_in_the_gutter() {
    let mut app = App::for_tests(vec![]);
    app.paste("one\ntwo");
    let frame = Frame::build(&mut app, 40, 6, None);
    let pane = frame.panes[0].as_ref().unwrap();
    let shown = pane.viewport.rows.len();
    assert_eq!(shown, 2);
    assert!(!pane.row(pane.rect.y).plain_text().starts_with('~'));
    for y in shown..pane.body.len() {
        let text = pane.row(pane.rect.y + y as u16).plain_text();
        assert!(text.starts_with('~'), "{text:?}");
        assert_eq!(text.trim_end(), "~", "{text:?}");
    }
}

/// With no gutter columns, the `~` takes the first text column, after the marker column.
#[test]
fn the_tilde_goes_in_the_first_text_column_when_there_is_no_gutter() {
    let theme = crate::config::Config::defaults().unwrap().theme;
    let geometry = |gutter: bool, markers: bool| Geometry {
        width: 6,
        number_width: 0,
        diagnostic_gutter: false,
        diff_gutter: gutter,
        markers,
        text_width: 4,
        left: 0,
    };
    assert_eq!(
        past_end_row(geometry(false, false), 6, &theme).plain_text(),
        "~     "
    );
    assert_eq!(
        past_end_row(geometry(false, true), 6, &theme).plain_text(),
        " ~    "
    );
    assert_eq!(
        past_end_row(geometry(true, false), 6, &theme).plain_text(),
        "~     "
    );
    let styled = past_end_row(geometry(true, false), 6, &theme).styled_spans();
    assert!(
        styled
            .iter()
            .any(|(text, style)| text == "~" && *style != Style::Plain)
    );
}

#[test]
fn editing_a_row_reuses_its_neighbors_and_emits_only_changed_cells() {
    let mut app = App::for_tests(vec![]);
    app.paste("unchanged above\nabc\nunchanged below");
    key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
    key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    key(&mut app, KeyCode::Right, KeyModifiers::NONE);
    let mut renderer = Renderer::default();
    let mut output = Vec::new();
    let old = Frame::build(&mut app, 80, 12, None);
    renderer.present(&mut output, old, false).unwrap();
    output.clear();
    let frame = Frame::build(&mut app, 80, 12, renderer.previous.as_ref());
    renderer.present(&mut output, frame, false).unwrap();
    assert!(output.is_empty());

    key(&mut app, KeyCode::Delete, KeyModifiers::NONE);
    key(&mut app, KeyCode::Char('Q'), KeyModifiers::SHIFT);
    let old = renderer.previous.as_ref().unwrap();
    let frame = Frame::build(&mut app, 80, 12, Some(old));
    let before = old.panes[0].as_ref().unwrap();
    let after = frame.panes[0].as_ref().unwrap();
    assert!(std::ptr::eq(before.row(0), after.row(0)));
    assert!(std::ptr::eq(before.row(2), after.row(2)));
    assert_eq!(after.row(1).damage(before.row(1)), 7..8);
    renderer.present(&mut output, frame, false).unwrap();
    let output = String::from_utf8(output).unwrap();
    assert!(output.contains('Q'));
    assert!(!output.contains("unchanged"));
    assert!(!output.contains("\u{1b}[2J"));
}

#[test]
fn shift_click_extends_the_cursor_in_use_not_the_first_selection() {
    let mut app = App::for_tests(vec![]);
    app.paste("abcdefghijklmnopqrstuvwxyz");
    key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
    let frame = Frame::build(&mut app, 80, 6, None);
    let column_of = |position: usize| {
        (0..80u16)
            .find(|&column| {
                matches!(
                    frame.hit_at(column, 0).map(|hit| hit.target),
                    Some(HitTarget::Editor(Some(p))) if p == position
                )
            })
            .unwrap()
    };
    let click = |app: &mut App, position: usize, modifiers: KeyModifiers, kind: MouseEventKind| {
        let column = column_of(position);
        app.mouse(
            MouseEvent {
                kind,
                column,
                row: 0,
                modifiers,
            },
            frame.hit_at(column, 0),
        );
    };
    // A selection at 2..4 and a cursor at 20. The cursor is the one in use.
    key(&mut app, KeyCode::Right, KeyModifiers::NONE);
    key(&mut app, KeyCode::Right, KeyModifiers::NONE);
    key(&mut app, KeyCode::Right, KeyModifiers::SHIFT);
    key(&mut app, KeyCode::Right, KeyModifiers::SHIFT);
    click(
        &mut app,
        20,
        KeyModifiers::CONTROL,
        MouseEventKind::Down(MouseButton::Left),
    );
    assert_eq!(app.buffer().selections().len(), 2);
    click(
        &mut app,
        24,
        KeyModifiers::SHIFT,
        MouseEventKind::Down(MouseButton::Left),
    );
    assert_eq!(
        app.buffer().selections(),
        &[crate::buffer::Selection {
            anchor: 20,
            head: 24
        }]
    );
}
