use super::*;
use super::{
    boxes::{input_line, push_title},
    geometry::{corner_y, geometry},
};

/// Draws a list popup: a query row, the rows around the selection, and the messages.
pub fn list_overlay(editor: Rect, theme: &Theme, view: &ListView) -> Option<Overlay> {
    if editor.height == 0 {
        return None;
    }
    let geo = geometry(editor, view.corner, view.wide);
    let border = usize::from(geo.framed);
    let mut lines: Vec<Line> = Vec::new();
    push_title(&mut lines, &geo, &view.title);
    lines.push(input_line(
        view.input,
        " ",
        view.count.as_deref(),
        geo.list_width,
    ));
    if view.finder && geo.framed && geo.space > 2 {
        lines.push(Line {
            text: "─".repeat(geo.list_width),
            ..Line::default()
        });
    }
    let count =
        geo.space
            .saturating_sub(lines.len())
            .min(if view.finder { usize::MAX } else { 10 });
    let preview = (geo.preview_width != 0).then(|| {
        let (lines, highlight) = match &view.preview {
            Some(pane) => preview_rows(
                &pane.text,
                pane.target,
                geo.preview_width.saturating_sub(3),
                geo.space,
                view.preview_wrap,
            ),
            None => (Vec::new(), None),
        };
        let styles = view
            .preview
            .as_ref()
            .and_then(|pane| pane.text.styles.get());
        let runs = lines
            .iter()
            .map(|line| styles.map_or_else(Vec::new, |styles| row_runs(styles, line)))
            .collect();
        Preview {
            width: geo.preview_width,
            lines,
            runs,
            highlight,
        }
    });
    let total = view.rows.len();
    let first = list_window(view.selected, total, count);
    let scroll = list_scroll(first, count, total, lines.len() + border);
    for (index, row) in view.rows.iter().enumerate().skip(first).take(count) {
        lines.push(Line {
            text: format!(" {}", row.text),
            shortcut: row.shortcut.as_ref().map(|shortcut| format!("{shortcut} ")),
            selected: index == view.selected,
            kind: row.kind,
            hint: false,
            // Clicks name the row's position, which is what `List::click` takes.
            item: Some(index),
            // The row text has a leading space, so the location starts one byte later.
            location: if row.location == 0 {
                0
            } else {
                row.location + 1
            },
            location_scope: None,
            input: None,
        });
    }
    if let Some(message) = (total == 0).then_some(view.empty.as_ref()).flatten() {
        lines.push(Line {
            text: message.clone(),
            ..Line::default()
        });
    }
    if view.finder {
        lines.resize_with(geo.space, Line::default);
    }
    let y = if view.corner.is_some() {
        corner_y(&geo, lines.len())
    } else {
        geo.y
    };
    Some(frame(Frame {
        editor,
        x: geo.x,
        y,
        width: geo.width,
        framed: geo.framed,
        title: &view.title,
        lines: lines.into_iter().take(geo.space).collect(),
        list_width: geo.list_width,
        preview,
        scroll,
        footer: view.footer.as_deref(),
        theme,
    }))
}

/// Index of the first visible item of a list with `len` items showing `count` rows.
/// The selection is kept near the middle of the window, clamped so the window never
/// runs past either end of the list.
pub fn list_window(selected: usize, len: usize, count: usize) -> usize {
    selected
        .saturating_sub(count / 2)
        .min(len.saturating_sub(count))
}

/// Scrollbar for a list window starting at `first`, drawn at rows `top..top + count`.
/// `None` when every item fits and no scrollbar is needed.
pub(super) fn list_scroll(
    first: usize,
    count: usize,
    total: usize,
    top: usize,
) -> Option<(ScrollPosition, Range<usize>)> {
    (count != 0 && total > count).then(|| {
        (
            ScrollPosition {
                start: first,
                visible: count,
                total,
            },
            top..top + count,
        )
    })
}
