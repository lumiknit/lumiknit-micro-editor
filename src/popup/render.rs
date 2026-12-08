//! Draws popups. Every popup builds its lines and calls [`frame`], which draws the box, the
//! title, the rows, the optional preview pane, and the scrollbar. The layouts differ only in
//! where the box goes: centered, in the top-right corner, beside the cursor, or as the
//! finder that fills the screen.

mod boxes;
mod completion;
mod dialogs;
mod draw;
mod geometry;
mod list;
mod preview;
mod wrap;

pub use completion::completion_overlay;
pub use dialogs::{confirm_overlay, doc_overlay, keys_overlay, prompt_overlay, search_overlay};
pub use draw::frame;
pub use list::{list_overlay, list_window};
pub use preview::{PreviewRow, paint_runs, preview_rows, row_runs};
pub use wrap::wrapped_lines;

use super::{LineInput, Row as ListRow, input::View, list::PreviewText};
use crate::{
    app::files::FileKind,
    theme::{TextStyle, Theme},
    ui::{Rect, ScrollPosition, screen::Row},
};
use std::{ops::Range, rc::Rc};

#[cfg(test)]
use self::{
    boxes::{input_line, key_line, paint_input},
    draw::paint_location,
    wrap::cut_cells,
};
#[cfg(test)]
use crate::ui::screen::Style;

/// A popup ready to draw: a box at `rect`, with one row per line.
pub struct Overlay {
    pub rect: Rect,
    pub rows: Vec<OverlayRow>,
    pub cursor: Option<(u16, u16)>,
    pub scroll: Option<(ScrollPosition, Range<usize>)>,
    pub menu_width: Option<u16>,
}

impl Overlay {
    /// A box with no cursor, scrollbar, or menu column.
    pub fn plain(rect: Rect, rows: Vec<OverlayRow>) -> Self {
        Self {
            rect,
            rows,
            cursor: None,
            scroll: None,
            menu_width: None,
        }
    }
}

pub struct OverlayRow {
    pub paint: Row,
    /// The list item this row shows. Clicks use it.
    pub menu_index: Option<usize>,
}

impl OverlayRow {
    /// A row that is not a list item.
    pub fn text(paint: Row) -> Self {
        Self {
            paint,
            menu_index: None,
        }
    }
}

/// One body row of a popup.
#[derive(Default)]
pub struct Line {
    pub text: String,
    /// Right-aligned on the row, such as the count or a command's shortcut.
    pub shortcut: Option<String>,
    pub selected: bool,
    /// Colors the row with the file kind's theme style, unless selected.
    pub kind: Option<FileKind>,
    /// Usage or key hint text, drawn with the `ui.popup.hint` style.
    pub hint: bool,
    /// The list item this row shows.
    pub item: Option<usize>,
    /// Bytes at the start of `text` drawn with the `location_scope` style. Zero for none.
    pub location: usize,
    /// The theme scope of the location. `None` means `ui.popup.location`.
    pub location_scope: Option<&'static str>,
    /// The row is a text input. It holds the text cursor and the selection, and `text` is
    /// not used.
    pub input: Option<InputLine>,
}

/// The visible part of a text input row, with the prefix that comes before the text.
pub struct InputLine {
    pub prefix: String,
    pub view: View,
    width: usize,
}

/// Where and how to draw one popup.
pub struct Frame<'a> {
    pub editor: Rect,
    /// Column and row of the box, relative to the editor.
    pub x: usize,
    pub y: usize,
    pub width: usize,
    /// Whether the box has a border. Without one, the title is the first row.
    pub framed: bool,
    pub title: &'a str,
    pub lines: Vec<Line>,
    /// Columns for the list part of each row, excluding the border and the preview.
    pub list_width: usize,
    pub preview: Option<PreviewPane>,
    pub scroll: Option<(ScrollPosition, Range<usize>)>,
    /// Text on the bottom border, at the right, such as the hidden-files toggle.
    pub footer: Option<&'a str>,
    pub theme: &'a Theme,
}

/// A preview's text, and the 1-based line to center and highlight, when the row has one.
#[derive(Clone)]
pub struct PreviewView {
    pub text: Rc<PreviewText>,
    pub target: Option<usize>,
}

/// The preview pane beside a list, `width` cells wide and `height` rows tall. Its rows are
/// split from the text when the frame is drawn. Without a view the pane is blank.
pub struct PreviewPane {
    pub width: usize,
    pub height: usize,
    pub wrap: bool,
    pub view: Option<PreviewView>,
}

impl PreviewPane {
    /// The rows of the pane, and the row of the target line, which is drawn like a selection.
    fn rows(&self) -> (Vec<PreviewRow>, Option<usize>) {
        match &self.view {
            Some(view) => preview_rows(
                &view.text,
                view.target,
                self.width.saturating_sub(3),
                self.height,
                self.wrap,
            ),
            None => (Vec::new(), None),
        }
    }
}

/// The list popup as the app describes it. The app computes the parts that depend on its
/// state, such as the finder's messages and preview text.
pub struct ListView<'a> {
    pub title: String,
    /// The query, drawn on the first row.
    pub input: &'a LineInput,
    /// Right-aligned on the query row, such as the match count.
    pub count: Option<String>,
    pub rows: Rc<[ListRow]>,
    pub selected: usize,
    /// Shown when no rows match, such as `No matches`.
    pub empty: Option<String>,
    /// Text on the bottom border, such as the hidden-files toggle of a finder.
    pub footer: Option<String>,
    /// The selected row's preview, shown beside the list in a wide finder.
    pub preview: Option<PreviewView>,
    /// Whether preview lines wrap. Otherwise they are cut at the pane's edge.
    pub preview_wrap: bool,
    pub finder: bool,
    /// Wide layout: most of the editor, with a preview pane when there is preview text.
    pub wide: bool,
    /// Top-right corner box, such as the buffer switcher.
    pub corner: Option<usize>,
}

#[cfg(test)]
mod tests;
