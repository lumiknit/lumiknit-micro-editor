use super::boxes::paint_input;
use super::*;
use crate::{popup::TAB_WIDTH, textutil::display_width, ui::screen::Style};
use unicode_width::UnicodeWidthStr;

/// The style of hint and usage text in a popup, such as the footer and key hints. Only
/// titles are bold, so hints are dim unless the theme says otherwise.
fn hint_style(theme: &Theme) -> Style {
    theme.style_or("ui.popup.hint", Style::Dim)
}

/// Paints a row text of `width` cells whose first `location` bytes get `location_style`. The
/// rest gets `style`. `fill` pads to its width, so the location takes only its own cells.
pub(super) fn paint_location(
    row: &mut Row,
    text: &str,
    location: usize,
    width: usize,
    location_style: Style,
    style: Style,
) {
    let (head, rest) = text.split_at(location);
    let head_cells = display_width(head, TAB_WIDTH).min(width);
    let used = row.fill(head, head_cells, location_style);
    row.fill(rest, width.saturating_sub(used), style);
}

/// Draws a popup box. The rows are already fitted to the space.
pub fn frame(spec: Frame) -> Overlay {
    let Frame {
        editor,
        x,
        y,
        width,
        framed,
        title,
        lines,
        list_width,
        preview,
        scroll,
        footer,
        theme,
    } = spec;
    let border = usize::from(framed);
    let inner_width = width.saturating_sub(2 * border);
    let preview_width = preview.as_ref().map_or(0, |pane| pane.width);
    let rule = "─".repeat(inner_width);
    let mut overlay = Vec::new();
    if framed {
        let mut row = Row::default();
        let title_text = format!(" {title} ");
        let title_width = title_text.width().min(inner_width.saturating_sub(2));
        let title_style = theme.style_or("ui.popup.title", Style::Plain);
        row.push("┌─", 2, Style::Plain);
        row.fill(&title_text, title_width, title_style);
        let rest = inner_width.saturating_sub(1 + title_width);
        row.push(&"─".repeat(rest), rest, Style::Plain);
        row.push("┐", 1, Style::Plain);
        overlay.push(OverlayRow::text(row));
    }
    let mut cursor = None;
    let (pane_rows, highlight) = preview
        .as_ref()
        .map_or((Vec::new(), None), PreviewPane::rows);
    let pane_styles = preview
        .as_ref()
        .and_then(|pane| pane.view.as_ref())
        .and_then(|view| view.text.styles.get());
    for (index, line) in lines.into_iter().enumerate() {
        let mut row = Row::default();
        if framed {
            row.push("│", 1, Style::Plain);
        }
        // The selected row keeps its reverse highlight; other file rows get their color.
        let style = if line.selected {
            Style::Reverse
        } else if let Some(kind) = line.kind {
            theme.style_or(kind.scope(), Style::Plain)
        } else if line.hint {
            hint_style(theme)
        } else {
            Style::Plain
        };
        let cursor_column = match &line.input {
            Some(input) => Some(paint_input(
                &mut row,
                input,
                line.shortcut.as_deref(),
                list_width,
                style,
            )),
            None if line.location != 0 && line.shortcut.is_none() => {
                // The location of a grep hit gets its own style, and the rest of the row
                // keeps the row style. A selected row keeps its reverse video.
                let scope = line.location_scope.unwrap_or("ui.popup.location");
                let location_style = match theme.style(scope) {
                    Some(location) if line.selected => {
                        Style::Themed(location.overlay(TextStyle::reversed()))
                    }
                    Some(location) => Style::Themed(location),
                    None => style,
                };
                paint_location(
                    &mut row,
                    &line.text,
                    line.location,
                    list_width,
                    location_style,
                    style,
                );
                None
            }
            None => {
                row.fill_aligned(&line.text, line.shortcut.as_deref(), list_width, style);
                None
            }
        };
        if preview.is_some() {
            row.push("│ ", 2, Style::Dim);
            let reverse = highlight == Some(index);
            let base = if reverse {
                Style::Reverse
            } else {
                Style::Plain
            };
            let width = preview_width.saturating_sub(2);
            match pane_rows.get(index) {
                Some(line) => {
                    let runs = pane_styles.map_or_else(Vec::new, |styles| row_runs(styles, line));
                    paint_runs(&mut row, &line.text, &runs, width, base, reverse);
                }
                None => row.spaces(width, base),
            }
        }
        if framed {
            row.push("│", 1, Style::Plain);
        }
        if let Some(column) = cursor_column {
            cursor = Some((
                editor.x + x as u16 + (border + column.min(list_width.saturating_sub(1))) as u16,
                editor.y + (y + border + index) as u16,
            ));
        }
        overlay.push(OverlayRow {
            paint: row,
            menu_index: line.item,
        });
    }
    if framed {
        let mut row = Row::default();
        match footer {
            Some(footer) => {
                let text = format!(" {footer} ");
                let cells = text.width().min(inner_width.saturating_sub(1));
                let rest = inner_width - cells;
                row.push("└", 1, Style::Plain);
                row.push(&"─".repeat(rest), rest, Style::Plain);
                row.fill(&text, cells, hint_style(theme));
                row.push("┘", 1, Style::Plain);
            }
            None => row.push(&format!("└{rule}┘"), width, Style::Plain),
        }
        overlay.push(OverlayRow::text(row));
    }
    Overlay {
        rect: Rect {
            x: editor.x + x as u16,
            y: editor.y + y as u16,
            width: width as u16,
            height: overlay.len() as u16,
        },
        rows: overlay,
        cursor,
        scroll,
        menu_width: (preview_width != 0).then_some((list_width + border) as u16),
    }
}
