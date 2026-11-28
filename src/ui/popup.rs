//! Overlays over the editor: the popup in front, the search row, the notifications, and the
//! diagnostic line. The popups themselves are drawn by `popup::render`.

use super::{
    Rect,
    screen::{Row, Style},
};
use crate::{
    app::{App, Popup},
    popup::render::{self, InputLine, Overlay, OverlayRow, paint_input, wrapped_lines},
    search::Search,
    app::NoticeLevel,
};
use unicode_width::UnicodeWidthStr;

/// The search bar: a dim `/ ` prompt, the query, and on the right the match position, the
/// marked count, and the keys.
pub(super) fn search_row(search: &Search, width: usize) -> (Row, u16) {
    const PROMPT: &str = "/ ";
    let prompt_width = PROMPT.width();
    let (current, _) = search.counts();
    let total = search.total_label();
    let marked = search.marked_count();
    let status = if marked > 0 {
        format!("{current}/{total}  {marked} selected")
    } else {
        format!("{current}/{total}")
    };
    let hint = if let Some(error) = &search.error {
        error.clone()
    } else {
        format!(
            "{status}  ↵ Next  ⇧↵ Previous  ↑↓ Move  {} Mark  ⌥↵ All  Esc Done",
            search.mark_key
        )
    };
    let room = width.saturating_sub(prompt_width);
    let hint_width = hint.width() + 2;
    let (input_width, hint) = if hint_width <= room.saturating_sub(12) {
        (room.saturating_sub(hint_width), hint)
    } else {
        let brief = if search.error.is_some() {
            "Invalid regex".into()
        } else {
            status
        };
        if brief.width() + 2 <= room.saturating_sub(9) {
            (room.saturating_sub(brief.width() + 2), brief)
        } else {
            (room, String::new())
        }
    };
    let line = InputLine {
        prefix: String::new(),
        view: search.input.view(input_width),
    };
    let mut row = Row::default();
    row.push(PROMPT, prompt_width, Style::Dim);
    let cursor = prompt_width
        + paint_input(&mut row, &line, Some(&hint), room, Style::Plain);
    (row, cursor as u16)
}

/// The widest notice stack, in cells.
const NOTICE_WIDTH: usize = 72;
/// The most rows the diagnostic overlay takes.
const DIAGNOSTIC_ROWS: usize = 4;

/// The top-right corner of the editor area, where the notices and the cursor line's
/// diagnostic are drawn. The notices come first, and the diagnostic goes under them. Each
/// block is right-aligned in one box as wide as the wider block. The newest notices are
/// kept when they do not all fit, and each notice starts with a colored bullet.
pub(super) fn corner_overlay(
    editor: Rect,
    app: &App,
    pane: usize,
    diagnostic: bool,
) -> Option<Overlay> {
    let height = usize::from(editor.height);
    let groups = notice_groups(editor, app, height);
    let notice_width = if groups.is_empty() {
        0
    } else {
        usize::from(editor.width).min(NOTICE_WIDTH)
    };
    let used: usize = groups.iter().map(|(_, lines)| lines.len()).sum();
    let diagnostic = diagnostic
        .then(|| diagnostic_lines(editor, app, pane, height - used))
        .flatten();
    let diagnostic_width = diagnostic.as_ref().map_or(0, |(_, width)| *width);
    let width = notice_width.max(diagnostic_width);
    if width == 0 {
        return None;
    }
    let body = app
        .theme()
        .style("ui.notification")
        .map_or(Style::Reverse, Style::Themed);
    let mut rows = Vec::new();
    for (level, lines) in groups.iter().rev() {
        let scope = match level {
            NoticeLevel::Info => "notification.info",
            NoticeLevel::Error => "notification.error",
            NoticeLevel::Warning => "notification.warning",
            NoticeLevel::Job => "notification.job",
        };
        let bullet = app
            .theme()
            .style(scope)
            .map_or(Style::Reverse, Style::Themed);
        for (index, line) in lines.iter().enumerate() {
            let mut paint = Row::default();
            paint.spaces(width - notice_width, Style::Plain);
            if index == 0 {
                paint.push("•", 1, bullet);
                paint.push(" ", 1, body);
            } else {
                paint.spaces(2, body);
            }
            paint.fill(line, notice_width - 2, body);
            rows.push(OverlayRow::text(paint));
        }
    }
    if let Some((lines, diagnostic_width)) = diagnostic {
        let style = app
            .theme()
            .style("ui.diagnostic")
            .map_or(Style::Reverse, Style::Themed);
        for line in lines {
            let mut paint = Row::default();
            paint.spaces(width - diagnostic_width, Style::Plain);
            paint.fill(&format!(" {line}"), diagnostic_width, style);
            rows.push(OverlayRow::text(paint));
        }
    }
    Some(Overlay::plain(
        Rect {
            x: editor.x + (editor.width - width as u16),
            y: editor.y,
            width: width as u16,
            height: rows.len() as u16,
        },
        rows,
    ))
}

/// The notices that fit in `height` rows, newest first. Each group holds the wrapped lines
/// of one notice.
fn notice_groups(editor: Rect, app: &App, height: usize) -> Vec<(NoticeLevel, Vec<String>)> {
    let width = usize::from(editor.width).min(NOTICE_WIDTH);
    if !app.notices_visible() || app.notices().is_empty() || width < 8 || height == 0 {
        return Vec::new();
    }
    let text_width = width - 2;
    let mut groups = Vec::new();
    let mut used = 0;
    for notice in app.notices().iter().rev() {
        let room = height - used;
        if room == 0 {
            break;
        }
        let text = if notice.count > 1 {
            format!("(x{}) {}", notice.count, notice.text.trim())
        } else {
            notice.text.trim().to_owned()
        };
        let mut lines = wrapped_lines(&text, text_width, room);
        if lines.is_empty() {
            lines.push(String::new());
        }
        used += lines.len();
        groups.push((notice.level, lines));
    }
    groups
}

/// The first diagnostic of the cursor's line, wrapped to the configured width within `room`
/// rows. Returns the lines and their width.
fn diagnostic_lines(editor: Rect, app: &App, pane: usize, room: usize) -> Option<(Vec<String>, usize)> {
    let diagnostics = app.pane_diagnostics(pane)?;
    let buffer = app.pane_buffer(pane);
    let text = buffer.text();
    let line = text.char_to_line(buffer.selections()[0].head);
    let line_start = text.line_to_char(line);
    let line_end = if line + 1 < text.len_lines() {
        text.line_to_char(line + 1)
    } else {
        text.len_chars() + 1
    };
    let diagnostic = diagnostics
        .overlapping(line_start..line_end)
        .min_by_key(|item| item.severity)?;
    let severity = diagnostic.severity;
    let width = usize::from(editor.width).min(app.diagnostic_options().max_width);
    let limit = room.min(DIAGNOSTIC_ROWS);
    if width < 8 || limit == 0 || diagnostic.message.trim().is_empty() {
        return None;
    }
    let message = format!("{}: {}", severity.label(), diagnostic.message);
    let lines = wrapped_lines(&message, width - 2, limit);
    (!lines.is_empty()).then_some((lines, width))
}

/// The popup over the editor, drawn from its kind. `cursor` is the text cursor of the
/// active pane, which completion and hover cards are placed beside.
pub(super) fn build_popup(
    editor: Rect,
    app: &App,
    popup: &Popup,
    cursor: Option<(u16, u16)>,
) -> Option<Overlay> {
    let theme = app.theme();
    match popup {
        Popup::List(list) => match &list.body {
            crate::popup::Body::Completion(completion) => {
                let options = app.autocomplete_options();
                render::completion_overlay(
                    editor,
                    cursor?,
                    theme,
                    completion,
                    list.selected,
                    options.max_height.get(),
                    options.border,
                )
            }
            _ => render::list_overlay(editor, theme, &app.list_view(list)),
        },
        Popup::Prompt(prompt) => {
            render::prompt_overlay(editor, theme, prompt.kind.label(), &prompt.input)
        }
        Popup::Confirm(kind) => render::confirm_overlay(editor, theme, *kind),
        Popup::Keys(keys) => render::keys_overlay(editor, theme, keys),
        Popup::Doc(doc) => render::doc_overlay(editor, cursor, theme, doc),
    }
}
