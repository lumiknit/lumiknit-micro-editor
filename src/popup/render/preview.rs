use super::*;
use super::{
    list::list_window,
    wrap::{cut_cells, wrapped_lines},
};
use crate::{popup::TAB_WIDTH, popup::list::LineStyles, text::cell_width, ui::screen::Style};
use unicode_segmentation::UnicodeSegmentation;

/// One drawn row of a preview: its text, and where it starts in its source line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewRow {
    pub text: String,
    /// Index of the source line in the preview text.
    pub source: usize,
    /// Char offset of the row's first char within the source line. Wrapped rows continue
    /// the line, so this is not zero for them.
    pub start: usize,
}

/// The rows of a preview pane `height` rows tall and `width` cells wide. Source lines are cut
/// at the edge, or wrapped when `wrap` is set. With a `target` line, the window is centered on
/// the target's first row, clamped to the start and end of the text, and that row is returned
/// as the highlight. Without one, or when the target is not in the text, the window starts at
/// the top of the text.
pub fn preview_rows(
    text: &PreviewText,
    target: Option<usize>,
    width: usize,
    height: usize,
    wrap: bool,
) -> (Vec<PreviewRow>, Option<usize>) {
    if width == 0 || height == 0 {
        return (Vec::new(), None);
    }
    let target_index = target
        .and_then(|line| line.checked_sub(text.first_line))
        .filter(|index| *index < text.lines);
    let mut rows: Vec<PreviewRow> = Vec::new();
    let mut target_row = None;
    for (source_index, source) in text.text.lines().enumerate() {
        if Some(source_index) == target_index {
            target_row = Some(rows.len());
        }
        // Rows past the window are never drawn, so stop once it is full. Before the target
        // is found, the window is full at `height` rows only when there is no target.
        match target_row {
            Some(row) if rows.len() >= row + height => break,
            None if target_index.is_none() && rows.len() >= height => break,
            _ => {}
        }
        if wrap {
            let wrapped = wrapped_lines(source, width, usize::MAX);
            if wrapped.is_empty() {
                rows.push(PreviewRow {
                    text: String::new(),
                    source: source_index,
                    start: 0,
                });
            }
            // Wrapped rows are consecutive pieces of the source line.
            let mut start = 0;
            for text in wrapped {
                let next = start + text.chars().count();
                rows.push(PreviewRow {
                    text,
                    source: source_index,
                    start,
                });
                start = next;
            }
        } else {
            rows.push(PreviewRow {
                text: cut_cells(source, width),
                source: source_index,
                start: 0,
            });
        }
    }
    let start = target_row.map_or(0, |row| list_window(row, rows.len(), height));
    let highlight = target_row.map(|row| row - start);
    let lines = rows.into_iter().skip(start).take(height).collect();
    (lines, highlight)
}

/// The styled runs of a drawn row: char ranges within the row's text, from the styles of its
/// source line.
pub fn row_runs(styles: &LineStyles, row: &PreviewRow) -> Vec<(Range<usize>, TextStyle)> {
    let Some(runs) = styles.get(row.source) else {
        return Vec::new();
    };
    let len = row.text.chars().count();
    runs.iter()
        .filter_map(|(range, style)| {
            let start = range.start.max(row.start);
            let end = range.end.min(row.start + len);
            (start < end).then(|| (start - row.start..end - row.start, *style))
        })
        .collect()
}

/// Paints the text of a preview row: each char gets the style of its run, and the rest the
/// `base` style. With `reverse`, the runs keep the selection's reverse video.
pub fn paint_runs(
    row: &mut Row,
    text: &str,
    runs: &[(Range<usize>, TextStyle)],
    width: usize,
    base: Style,
    reverse: bool,
) {
    let mut column = 0;
    let mut char_index = 0;
    for glyph in text.graphemes(true) {
        let cells = cell_width(glyph, column, TAB_WIDTH);
        if column + cells > width {
            break;
        }
        let style = match runs.iter().find(|(range, _)| range.contains(&char_index)) {
            Some((_, style)) if reverse => Style::Themed(style.overlay(TextStyle::reversed())),
            Some((_, style)) => Style::Themed(*style),
            None => base,
        };
        row.glyph(glyph, cells, style, false);
        column += cells;
        char_index += glyph.chars().count();
    }
    row.spaces(width.saturating_sub(column), base);
}
