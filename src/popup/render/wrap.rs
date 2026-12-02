use crate::{popup::TAB_WIDTH, text::cell_width};
use unicode_segmentation::UnicodeSegmentation;

/// The start of `line` that fits in `width` cells.
pub(super) fn cut_cells(line: &str, width: usize) -> String {
    let mut output = String::new();
    let mut cells = 0;
    for glyph in line.graphemes(true) {
        let size = cell_width(glyph, cells, TAB_WIDTH);
        if cells + size > width {
            break;
        }
        output.push_str(glyph);
        cells += size;
    }
    output
}

/// Wraps `text` to `width` cells, one line per source line, at most `limit` lines.
pub fn wrapped_lines(text: &str, width: usize, limit: usize) -> Vec<String> {
    let mut output = Vec::new();
    // Nothing fits in zero cells, and the caller asked for no lines.
    if width == 0 || limit == 0 {
        return output;
    }
    for line in text.lines() {
        let mut current = String::new();
        let mut cells = 0;
        for glyph in line.graphemes(true) {
            let size = cell_width(glyph, cells, TAB_WIDTH);
            // A glyph wider than the whole width still goes on its own line, rather than
            // leaving an empty line behind.
            if cells + size > width && !current.is_empty() {
                output.push(std::mem::take(&mut current));
                if output.len() == limit {
                    return output;
                }
                cells = 0;
            }
            current.push_str(glyph);
            cells += size;
        }
        output.push(current);
        if output.len() == limit {
            break;
        }
    }
    output
}
