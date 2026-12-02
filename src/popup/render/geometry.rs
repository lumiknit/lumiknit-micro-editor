use super::*;

/// Size and place of a box, shared by the list, keys, prompts, and confirm dialogs.
pub(super) struct Geometry {
    pub(super) width: usize,
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) framed: bool,
    pub(super) inner_width: usize,
    pub(super) list_width: usize,
    pub(super) preview_width: usize,
    /// Body rows that fit under the box's title.
    pub(super) space: usize,
}

/// `corner` is the width of a box in the top-right corner. `finder` fills most of the
/// editor, and gets a preview pane when it is wide enough.
pub(super) fn geometry(editor: Rect, corner: Option<usize>, finder: bool) -> Geometry {
    let screen_width = editor.width;
    let screen_rows = usize::from(editor.height);
    let margin = if corner.is_none() && screen_width >= 10 {
        4
    } else {
        0
    };
    let width = if finder {
        screen_width.saturating_sub(if screen_width >= 26 { 10 } else { margin })
    } else {
        screen_width
            .saturating_sub(margin)
            .min(corner.unwrap_or(76).min(76) as u16)
    };
    let width = usize::from(width);
    let framed = width >= 6 && screen_rows >= 5;
    let border = usize::from(framed);
    let inner_width = width.saturating_sub(2 * border);
    // Split only on wide screens, so narrow ones keep room for long paths.
    let preview_width = if finder && screen_width >= 100 {
        inner_width / 2
    } else {
        0
    };
    let list_width = inner_width.saturating_sub(preview_width);
    let x = if corner.is_some() {
        usize::from(screen_width).saturating_sub(width)
    } else {
        (usize::from(screen_width).saturating_sub(width)) / 2
    };
    let top_finder = finder && screen_rows >= 12;
    let y = if top_finder {
        3
    } else if corner.is_some() {
        0
    } else {
        (screen_rows / 5).min(screen_rows.saturating_sub(3 + 2 * border))
    };
    let space = screen_rows
        .saturating_sub(y)
        .saturating_sub(2 * border)
        .saturating_sub(if top_finder { 3 } else { 0 });
    Geometry {
        width,
        x,
        y,
        framed,
        inner_width,
        list_width,
        preview_width,
        space,
    }
}

/// The top row of a corner box: it sits at the bottom of the space, with its rows above the
/// bottom edge.
pub(super) fn corner_y(geo: &Geometry, rows: usize) -> usize {
    geo.space - rows.min(geo.space)
}

/// Rows above and below the cursor's row, inside the editor.
pub(super) fn rows_around(editor: Rect, cursor: (u16, u16)) -> (usize, usize) {
    let above = usize::from(cursor.1.saturating_sub(editor.y));
    let below = usize::from(editor.height).saturating_sub(above + 1);
    (above, below)
}

/// A `width` by `height` box beside the cursor: under it, or over it when `above`. The box
/// moves left when it would pass the right edge of the editor.
pub(super) fn beside_cursor(
    editor: Rect,
    cursor: (u16, u16),
    width: usize,
    height: usize,
    above: bool,
) -> Rect {
    Rect {
        x: cursor
            .0
            .min((editor.x + editor.width).saturating_sub(width as u16)),
        y: if above {
            cursor.1.saturating_sub(height as u16)
        } else {
            cursor.1 + 1
        },
        width: width as u16,
        height: height as u16,
    }
}
