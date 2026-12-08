use super::*;
use super::{
    boxes::{input_line, key_line, push_title, simple_box, with_edges},
    geometry::{beside_cursor, corner_y, geometry, rows_around},
};
use crate::{
    popup::{Anchor, Confirm, Doc, Keys},
    search::Search,
    ui::screen::Style,
};
use unicode_width::UnicodeWidthStr;

/// Keys hint box for a pending prefix, in the top-right corner.
pub fn keys_overlay(editor: Rect, theme: &Theme, keys: &Keys) -> Option<Overlay> {
    if editor.height == 0 {
        return None;
    }
    let corner = keys
        .hints
        .iter()
        .map(|hint| hint.width() + 2)
        .max()
        .unwrap_or(0)
        .max(keys.title.width())
        + 2;
    let geo = geometry(editor, Some(corner), false);
    let mut lines = Vec::new();
    push_title(&mut lines, &geo, &keys.title);
    lines.extend(keys.hints.iter().map(|hint| key_line(hint)));
    lines.push(key_line("Esc  Cancel"));
    let y = corner_y(&geo, lines.len());
    Some(simple_box(editor, theme, &geo, y, &keys.title, lines, None))
}

/// A confirm dialog: its question, the unsaved buffers it lists (if any), then the keys it
/// answers to.
pub fn confirm_overlay(
    editor: Rect,
    theme: &Theme,
    confirm: &Confirm,
    unsaved: &[String],
) -> Option<Overlay> {
    if editor.height == 0 {
        return None;
    }
    let geo = geometry(editor, None, false);
    let title = confirm.label();
    let mut lines = Vec::new();
    if !geo.framed {
        lines.push(Line {
            text: title.to_string(),
            ..Line::default()
        });
    }
    // Keep the rows for the blank lines and the action row, so the list fits the screen.
    let room = geo.space.saturating_sub(lines.len() + 3);
    if !unsaved.is_empty() && room > 0 {
        let fits = unsaved.len() <= room;
        let named = if fits {
            unsaved.len()
        } else {
            room.saturating_sub(1)
        };
        lines.push(Line::default());
        lines.extend(unsaved.iter().take(named).map(|label| Line {
            text: label.clone(),
            ..Line::default()
        }));
        if !fits && named < unsaved.len() {
            lines.push(Line {
                text: format!("… and {} more", unsaved.len() - named),
                ..Line::default()
            });
        }
        lines.push(Line::default());
    }
    lines.push(Line {
        text: confirm.actions().into(),
        ..Line::default()
    });
    Some(simple_box(editor, theme, &geo, geo.y, &title, lines, None))
}

/// A one-line prompt: the typed text on a row, with the cursor and selection.
pub fn prompt_overlay(
    editor: Rect,
    theme: &Theme,
    title: &str,
    input: &LineInput,
) -> Option<Overlay> {
    if editor.height == 0 {
        return None;
    }
    let geo = geometry(editor, None, false);
    let mut lines = Vec::new();
    push_title(&mut lines, &geo, title);
    lines.push(input_line(input, "> ", None, geo.inner_width));
    Some(simple_box(editor, theme, &geo, geo.y, title, lines, None))
}

/// The live search input and its current match status in the bottom-right corner.
pub fn search_overlay(editor: Rect, theme: &Theme, search: &Search) -> Option<Overlay> {
    if editor.height == 0 {
        return None;
    }
    let geo = geometry(editor, Some(68), false);
    let (current, _) = search.counts();
    let total = search.total_label();
    let marked = search.marked_count();
    let status = if search.error.is_some() {
        "Invalid regex".to_owned()
    } else if marked > 0 {
        format!("{current}/{total}  {marked} selected")
    } else {
        format!("{current}/{total}")
    };
    let right = (status.width() + 9 <= geo.inner_width).then_some(status.as_str());
    let line = input_line(&search.input, "", right, geo.inner_width);
    let footer = search.error.clone().unwrap_or_else(|| {
        format!(
            "↵ Next  ⇧↵ Previous  ↑↓ Move  {} Mark  ⌥↵ All  Esc Done",
            search.mark_key
        )
    });
    Some(simple_box(
        editor,
        theme,
        &geo,
        corner_y(&geo, 1),
        "Search",
        vec![line],
        Some(&footer),
    ))
}

/// A text popup. A corner box holds one line per text line. A cursor card wraps the text
/// beside the cursor.
pub fn doc_overlay(
    editor: Rect,
    cursor: Option<(u16, u16)>,
    theme: &Theme,
    doc: &Doc,
) -> Option<Overlay> {
    let text = doc.body();
    match doc.anchor {
        Anchor::Corner => {
            if editor.height == 0 {
                return None;
            }
            let corner = text
                .lines()
                .map(|line| line.width() + 2)
                .max()
                .unwrap_or(0)
                .max(doc.title.width() + 4)
                + 2;
            let geo = geometry(editor, Some(corner.max(28)), false);
            let mut lines = Vec::new();
            push_title(&mut lines, &geo, doc.title);
            let wrap_width = geo.inner_width.saturating_sub(2).max(1);
            let limit = geo.space.saturating_sub(lines.len());
            for line in wrapped_lines(&text, wrap_width, limit) {
                lines.push(Line {
                    text: format!(" {line}"),
                    ..Line::default()
                });
            }
            if lines.is_empty() {
                lines.push(Line::default());
            }
            let y = corner_y(&geo, lines.len());
            Some(simple_box(editor, theme, &geo, y, doc.title, lines, None))
        }
        Anchor::Cursor => card_overlay(editor, cursor?, theme, &text),
    }
}

/// Hover card under the cursor, or over it when the space above is larger.
fn card_overlay(editor: Rect, cursor: (u16, u16), theme: &Theme, text: &str) -> Option<Overlay> {
    let (above, below) = rows_around(editor, cursor);
    let width = usize::from(editor.width).min(64);
    let limit = above.max(below).saturating_sub(2);
    if width < 8 || limit == 0 {
        return None;
    }
    let lines = wrapped_lines(text, width - 4, limit);
    if lines.is_empty() {
        return None;
    }
    let height = lines.len() + 2;
    let place_above = below < height && above > below;
    let body_style = theme.style_or("ui.completion", Style::Plain);
    let border_style = theme.style_or("ui.completion.border", Style::Plain);
    let rows = lines
        .iter()
        .map(|line| {
            let mut paint = Row::default();
            paint.push("│", 1, border_style);
            paint.fill(&format!(" {line}"), width - 2, body_style);
            paint.push("│", 1, border_style);
            OverlayRow::text(paint)
        })
        .collect();
    Some(Overlay::plain(
        beside_cursor(editor, cursor, width, height, place_above),
        with_edges(rows, width, border_style),
    ))
}
