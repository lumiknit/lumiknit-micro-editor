use super::geometry::Geometry;
use super::*;
use crate::{popup::TAB_WIDTH, textutil::display_width, ui::screen::Style};

/// A top or bottom edge of a box: `left`, a rule filling `width` cells, then `right`.
pub fn edge_row(left: char, right: char, width: usize, style: Style) -> OverlayRow {
    let mut paint = Row::default();
    paint.push(
        &format!("{left}{}{right}", "─".repeat(width.saturating_sub(2))),
        width,
        style,
    );
    OverlayRow::text(paint)
}

/// Without a border, a box shows its title as the first row, when there is room for it.
pub(super) fn push_title(lines: &mut Vec<Line>, geo: &Geometry, title: &str) {
    if !geo.framed && geo.space > 1 {
        lines.push(Line {
            text: title.to_owned(),
            ..Line::default()
        });
    }
}

/// The query row of a list or prompt. `right` is drawn at the end of the row, such as the
/// match count.
pub(super) fn input_line(
    input: &LineInput,
    prefix: &str,
    right: Option<&str>,
    width: usize,
) -> Line {
    let right_cells = right.map_or(0, |text| display_width(text, TAB_WIDTH));
    let gap = if right_cells > 0 { 2 } else { 0 };
    let room = width.saturating_sub(display_width(prefix, TAB_WIDTH) + right_cells + gap);
    Line {
        shortcut: right.map(str::to_owned),
        input: Some(InputLine {
            prefix: prefix.to_owned(),
            view: input.view(room),
            width: room,
        }),
        ..Line::default()
    }
}

/// Paints a text input in `width` cells: the prefix, the text before the selection, the
/// selection in reverse, the text after it, and `right` at the end. Returns the cursor column.
pub(super) fn paint_input(
    row: &mut Row,
    line: &InputLine,
    right: Option<&str>,
    width: usize,
    style: Style,
) -> usize {
    let view = &line.view;
    let prefix = display_width(&line.prefix, TAB_WIDTH);
    let before = display_width(&view.before, TAB_WIDTH);
    let selected = display_width(&view.selected, TAB_WIDTH);
    let after = display_width(&view.after, TAB_WIDTH);
    row.push(&line.prefix, prefix, style);
    if view.more_before {
        row.push("‹", 1, Style::Dim);
    }
    row.push(&view.before, before, style);
    row.push(&view.selected, selected, Style::Reverse);
    row.push(&view.after, after, style);
    let mut used = usize::from(view.more_before) + before + selected + after;
    if view.more_after {
        row.spaces(line.width.saturating_sub(used + 1), style);
        row.push("›", 1, Style::Dim);
        used = line.width;
    }
    let used = prefix + used;
    match right.filter(|text| !text.is_empty()) {
        Some(right) => {
            let right_cells = display_width(right, TAB_WIDTH);
            if used + right_cells <= width {
                row.spaces(width - used - right_cells, style);
                row.fill(right, right_cells, style);
            } else {
                row.spaces(width.saturating_sub(used), style);
            }
        }
        None => row.spaces(width.saturating_sub(used), style),
    }
    prefix + view.cursor
}

/// A box that draws `lines` under `title` at row `y`, across the width of the geometry. The
/// lines are cut to the space, which is at least one row.
pub(super) fn simple_box(
    editor: Rect,
    theme: &Theme,
    geo: &Geometry,
    y: usize,
    title: &str,
    lines: Vec<Line>,
    footer: Option<&str>,
) -> Overlay {
    frame(Frame {
        editor,
        x: geo.x,
        y,
        width: geo.width,
        framed: geo.framed,
        title,
        lines: lines.into_iter().take(geo.space.max(1)).collect(),
        // Without a preview the list is the whole inner width.
        list_width: geo.inner_width,
        preview: None,
        scroll: None,
        footer,
        theme,
    })
}

/// One key hint row, `key  description`. The key gets the `ui.popup.key` style and the
/// description the row's normal color.
pub(super) fn key_line(hint: &str) -> Line {
    let text = format!(" {hint}");
    match hint.split_once("  ") {
        Some((key, _)) => Line {
            text,
            location: key.len() + 1,
            location_scope: Some("ui.popup.key"),
            ..Line::default()
        },
        None => Line {
            text,
            ..Line::default()
        },
    }
}

/// Puts a top and a bottom edge of `width` cells around `rows`.
pub(super) fn with_edges(mut rows: Vec<OverlayRow>, width: usize, style: Style) -> Vec<OverlayRow> {
    rows.insert(0, edge_row('┌', '┐', width, style));
    rows.push(edge_row('└', '┘', width, style));
    rows
}
