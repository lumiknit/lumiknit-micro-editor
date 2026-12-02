use super::*;
use super::{
    boxes::with_edges,
    geometry::{beside_cursor, rows_around},
    list::list_scroll,
};
use crate::{app::Completion, ui::screen::Style};
use unicode_width::UnicodeWidthStr;

/// The completion list under the cursor, with the documentation of the selected candidate
/// beside it when there is room.
pub fn completion_overlay(
    editor: Rect,
    cursor: (u16, u16),
    theme: &Theme,
    list: &Completion,
    selected: usize,
    max_height: usize,
    border_enabled: bool,
) -> Option<Overlay> {
    let (above, below) = rows_around(editor, cursor);
    let desired = list.candidates.len().min(max_height);
    let border = usize::from(border_enabled && editor.width >= 6 && above.max(below) >= 3);
    let place_above = desired + 2 * border > below && above > below;
    let available = if place_above { above } else { below };
    let count = desired.min(available.saturating_sub(2 * border));
    if count == 0 || editor.width == 0 {
        return None;
    }
    let first = list_window(selected, list.candidates.len(), count);
    let width = list
        .candidates
        .iter()
        .map(|item| item.label.width() + 5 + 2 * border)
        .max()
        .unwrap_or_default()
        .min(44)
        .min(usize::from(editor.width));
    let doc_width = usize::from(editor.width).saturating_sub(width).min(52);
    let doc = if list.armed && doc_width >= 24 {
        list.candidates
            .get(selected)
            .and_then(|item| item.documentation.as_deref())
    } else {
        None
    };
    let doc_lines = doc
        .map(|doc| {
            wrapped_lines(
                doc,
                doc_width.saturating_sub(3),
                available.saturating_sub(2 * border),
            )
        })
        .unwrap_or_default();
    let height = count.max(doc_lines.len());
    let doc_width = if doc_lines.is_empty() { 0 } else { doc_width };
    let body_style = theme.style_or("ui.completion", Style::Plain);
    let selected_style = theme.style_or("ui.completion.selected", Style::Plain);
    let border_style = theme.style_or("ui.completion.border", Style::Plain);
    let doc_style = theme.style_or("ui.completion.documentation", Style::Plain);
    let width_with_docs = width + doc_width;
    let rows = list
        .candidates
        .iter()
        .enumerate()
        .skip(first)
        .take(count)
        .map(Some)
        .chain(std::iter::repeat_with(|| None))
        .take(height)
        .enumerate()
        .map(|(line, item)| {
            let mut paint = Row::default();
            if border != 0 {
                paint.push("│", 1, border_style);
            }
            if let Some((index, item)) = item {
                let style = if list.armed && index == selected {
                    selected_style
                } else {
                    body_style
                };
                paint.fill_aligned(
                    &format!(" {}", item.label),
                    Some(item.kind),
                    width.saturating_sub(2 * border),
                    style,
                );
            } else {
                paint.spaces(width.saturating_sub(2 * border), body_style);
            }
            if border != 0 {
                paint.push("│", 1, border_style);
            }
            if doc_width != 0 {
                paint.push("│ ", 2, border_style);
                paint.fill(
                    doc_lines.get(line).map_or("", String::as_str),
                    doc_width.saturating_sub(3),
                    doc_style,
                );
                paint.push(if border != 0 { "│" } else { " " }, 1, border_style);
            }
            OverlayRow {
                paint,
                menu_index: item.map(|(index, _)| index),
            }
        })
        .collect::<Vec<_>>();
    let rows = if border != 0 {
        with_edges(rows, width_with_docs, border_style)
    } else {
        rows
    };
    Some(Overlay {
        rect: beside_cursor(
            editor,
            cursor,
            width_with_docs,
            height + 2 * border,
            place_above,
        ),
        rows,
        cursor: Some(cursor),
        scroll: (doc_width == 0)
            .then(|| list_scroll(first, count, list.candidates.len(), border))
            .flatten(),
        menu_width: (doc_width != 0).then_some(width as u16),
    })
}
