//! Draws popups. Every popup builds its lines and calls [`frame`], which draws the box, the
//! title, the rows, the optional preview pane, and the scrollbar. The layouts differ only in
//! where the box goes: centered, in the top-right corner, beside the cursor, or as the
//! finder that fills the screen.

use super::{
    Anchor, Confirm, Doc, Keys, LineInput, Row as ListRow, TAB_WIDTH,
    input::View,
    list::{LineStyles, PreviewText},
};
use crate::{
    app::{Completion, files::FileKind},
    search::Search,
    text::cell_width,
    textutil::display_width,
    theme::{TextStyle, Theme},
    ui::{
        Rect, ScrollPosition,
        screen::{Row, Style},
    },
};
use std::{ops::Range, rc::Rc};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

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

/// The style of hint and usage text in a popup, such as the footer and key hints. Only
/// titles are bold, so hints are dim unless the theme says otherwise.
fn hint_style(theme: &Theme) -> Style {
    theme.style_or("ui.popup.hint", Style::Dim)
}

/// Paints a row text of `width` cells whose first `location` bytes get `location_style`. The
/// rest gets `style`. `fill` pads to its width, so the location takes only its own cells.
fn paint_location(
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

/// The preview pane beside a list: its width, and one text line per row. `highlight` is the
/// row of the target line, drawn like a selected row.
pub struct Preview {
    pub width: usize,
    pub lines: Vec<PreviewRow>,
    /// The styled runs of each row, parallel to `lines`.
    pub runs: Vec<Vec<(Range<usize>, TextStyle)>>,
    pub highlight: Option<usize>,
}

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
    pub preview: Option<Preview>,
    pub scroll: Option<(ScrollPosition, Range<usize>)>,
    /// Text on the bottom border, at the right, such as the hidden-files toggle.
    pub footer: Option<&'a str>,
    pub theme: &'a Theme,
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
    let preview_pane = preview.as_ref();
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
        if let Some(pane) = preview_pane {
            row.push("│ ", 2, Style::Dim);
            let reverse = pane.highlight == Some(index);
            let base = if reverse {
                Style::Reverse
            } else {
                Style::Plain
            };
            let width = preview_width.saturating_sub(2);
            match (pane.lines.get(index), pane.runs.get(index)) {
                (Some(line), Some(runs)) => {
                    paint_runs(&mut row, &line.text, runs, width, base, reverse);
                }
                _ => row.spaces(width, base),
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

/// Size and place of a box, shared by the list, keys, prompts, and confirm dialogs.
struct Geometry {
    width: usize,
    x: usize,
    y: usize,
    framed: bool,
    inner_width: usize,
    list_width: usize,
    preview_width: usize,
    /// Body rows that fit under the box's title.
    space: usize,
}

/// `corner` is the width of a box in the top-right corner. `finder` fills most of the
/// editor, and gets a preview pane when it is wide enough.
fn geometry(editor: Rect, corner: Option<usize>, finder: bool) -> Geometry {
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

/// A preview's text, and the 1-based line to center and highlight, when the row has one.
pub struct PreviewView {
    pub text: Rc<PreviewText>,
    pub target: Option<usize>,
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

/// Without a border, a box shows its title as the first row, when there is room for it.
fn push_title(lines: &mut Vec<Line>, geo: &Geometry, title: &str) {
    if !geo.framed && geo.space > 1 {
        lines.push(Line {
            text: title.to_owned(),
            ..Line::default()
        });
    }
}

/// The query row of a list or prompt. `right` is drawn at the end of the row, such as the
/// match count.
fn input_line(input: &LineInput, prefix: &str, right: Option<&str>, width: usize) -> Line {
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
fn paint_input(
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

/// The top row of a corner box: it sits at the bottom of the space, with its rows above the
/// bottom edge.
fn corner_y(geo: &Geometry, rows: usize) -> usize {
    geo.space - rows.min(geo.space)
}

/// A box that draws `lines` under `title` at row `y`, across the width of the geometry. The
/// lines are cut to the space, which is at least one row.
fn simple_box(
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
fn key_line(hint: &str) -> Line {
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

/// A confirm dialog: its question, then the keys it answers to.
pub fn confirm_overlay(editor: Rect, theme: &Theme, confirm: &Confirm) -> Option<Overlay> {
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
            let geo = geometry(editor, Some(28), false);
            let mut lines = Vec::new();
            push_title(&mut lines, &geo, doc.title);
            lines.push(Line {
                text: format!(" {text}"),
                ..Line::default()
            });
            let y = corner_y(&geo, lines.len());
            Some(simple_box(editor, theme, &geo, y, doc.title, lines, None))
        }
        Anchor::Cursor => card_overlay(editor, cursor?, theme, &text),
    }
}

/// Rows above and below the cursor's row, inside the editor.
fn rows_around(editor: Rect, cursor: (u16, u16)) -> (usize, usize) {
    let above = usize::from(cursor.1.saturating_sub(editor.y));
    let below = usize::from(editor.height).saturating_sub(above + 1);
    (above, below)
}

/// A `width` by `height` box beside the cursor: under it, or over it when `above`. The box
/// moves left when it would pass the right edge of the editor.
fn beside_cursor(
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

/// Puts a top and a bottom edge of `width` cells around `rows`.
fn with_edges(mut rows: Vec<OverlayRow>, width: usize, style: Style) -> Vec<OverlayRow> {
    rows.insert(0, edge_row('┌', '┐', width, style));
    rows.push(edge_row('└', '┘', width, style));
    rows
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
fn list_scroll(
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

/// The start of `line` that fits in `width` cells.
fn cut_cells(line: &str, width: usize) -> String {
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

#[cfg(test)]
mod tests {
    use super::{
        LineInput, PreviewRow, Row, Style, cut_cells, input_line, list_window, paint_input,
        paint_location, preview_rows, row_runs, wrapped_lines,
    };
    use crate::popup::{
        input::Motion,
        list::{LineStyles, PreviewText},
    };
    use crate::theme::TextStyle;

    /// The text of each row, for comparing rows.
    fn texts(rows: Vec<PreviewRow>) -> Vec<String> {
        rows.into_iter().map(|row| row.text).collect()
    }

    #[test]
    fn wrapped_lines_never_starts_with_an_empty_line() {
        // A glyph wider than the width goes alone on its line, with no empty line before it.
        assert_eq!(wrapped_lines("漢字", 1, 10), vec!["漢", "字"]);
        assert_eq!(wrapped_lines("漢字", 2, 10), vec!["漢", "字"]);
        assert_eq!(wrapped_lines("abcdef", 4, 10), vec!["abcd", "ef"]);
    }

    #[test]
    fn wrapped_lines_keeps_source_lines_and_limit() {
        assert_eq!(wrapped_lines("a\n\nb", 5, 10), vec!["a", "", "b"]);
        assert_eq!(wrapped_lines("abcdef", 2, 2), vec!["ab", "cd"]);
        assert_eq!(wrapped_lines("", 5, 10), Vec::<String>::new());
    }

    #[test]
    fn wrapped_lines_zero_width_or_limit_is_empty() {
        assert!(wrapped_lines("abc", 0, 10).is_empty());
        assert!(wrapped_lines("abc", 5, 0).is_empty());
    }

    #[test]
    fn input_marker_stays_at_the_edge_before_the_status() {
        let mut input = LineInput::default();
        input.set_text("éabc한글");
        input.move_to(Motion::LineStart, false);
        let line = input_line(&input, "", Some("8/9"), 10);
        let mut row = Row::default();
        let cursor = paint_input(
            &mut row,
            line.input.as_ref().unwrap(),
            line.shortcut.as_deref(),
            10,
            Style::Plain,
        );
        assert_eq!(row.plain_text(), "éabc›  8/9");
        assert_eq!(cursor, 0);
    }

    #[test]
    fn list_window_keeps_selection_centered() {
        // 20 items, 5 rows.
        assert_eq!(list_window(0, 20, 5), 0); // top: window stays at the start
        assert_eq!(list_window(2, 20, 5), 0); // still before the centering point
        assert_eq!(list_window(10, 20, 5), 8); // middle: selection in the center row
        assert_eq!(list_window(19, 20, 5), 15); // bottom: window stops at the end
    }

    #[test]
    fn list_window_when_list_fits() {
        assert_eq!(list_window(0, 3, 5), 0);
        assert_eq!(list_window(2, 3, 5), 0);
        assert_eq!(list_window(0, 0, 5), 0);
        assert_eq!(list_window(0, 0, 0), 0);
    }

    /// A preview text of `count` lines, `line 1` to `line N`, from source line `first`.
    fn preview_text(first: usize, count: usize) -> PreviewText {
        let text = (first..first + count)
            .map(|n| format!("line {n}\n"))
            .collect();
        PreviewText::new(text, first, None)
    }

    /// The rows of a preview with the source lines of `count` lines from line 1.
    fn rows_of(
        text: &PreviewText,
        target: Option<usize>,
        height: usize,
    ) -> (Vec<String>, Option<usize>) {
        let (rows, highlight) = preview_rows(text, target, 20, height, false);
        (texts(rows), highlight)
    }

    #[test]
    fn location_paint_keeps_the_row_width() {
        let text = " src/a.rs:12: let x = 1;";
        for width in [0, 5, 14, text.len(), 40] {
            let mut row = Row::default();
            paint_location(&mut row, text, 10, width, Style::Reverse, Style::Plain);
            assert_eq!(row.cells, width, "width {width}");
        }
        // The body must still be drawn after the location, not swallowed by its padding.
        let mut row = Row::default();
        paint_location(&mut row, text, 10, 40, Style::Reverse, Style::Plain);
        assert!(row.plain_text().starts_with(" src/a.rs:12: let x = 1;"));
    }

    #[test]
    fn key_hints_style_only_the_key() {
        let line = super::key_line("( ) b  parentheses");
        assert_eq!(line.text, " ( ) b  parentheses");
        // The leading space and the key `( ) b` are the location.
        assert_eq!(&line.text[..line.location], " ( ) b");
        assert_eq!(line.location_scope, Some("ui.popup.key"));
        assert_eq!(super::key_line("Esc").location, 0);
    }

    #[test]
    fn row_runs_follow_the_wrapped_pieces_of_a_line() {
        let text = PreviewText::new("abcdef\n".into(), 1, None);
        let (rows, _) = preview_rows(&text, None, 4, 10, true);
        assert_eq!(texts(rows.clone()), vec!["abcd", "ef"]);
        let styles: LineStyles = vec![vec![(2..5, TextStyle::reversed())]];
        // The run starts in the first piece and ends in the second, which gets the rest.
        let first: Vec<_> = row_runs(&styles, &rows[0])
            .into_iter()
            .map(|r| r.0)
            .collect();
        let second: Vec<_> = row_runs(&styles, &rows[1])
            .into_iter()
            .map(|r| r.0)
            .collect();
        assert_eq!(first, vec![2..4]);
        assert_eq!(second, vec![0..1]);
    }

    #[test]
    fn preview_without_target_starts_at_the_top() {
        let text = preview_text(1, 100);
        let (lines, highlight) = rows_of(&text, None, 3);
        assert_eq!(lines, vec!["line 1", "line 2", "line 3"]);
        assert_eq!(highlight, None);
    }

    #[test]
    fn preview_centers_the_target_line() {
        let text = preview_text(1, 100);
        let (lines, highlight) = rows_of(&text, Some(50), 10);
        assert_eq!(lines.len(), 10);
        assert_eq!(lines[0], "line 45");
        assert_eq!(highlight, Some(5));
        assert_eq!(lines[5], "line 50");
    }

    #[test]
    fn preview_clamps_the_window_at_the_start() {
        let text = preview_text(1, 100);
        let (lines, highlight) = rows_of(&text, Some(2), 10);
        assert_eq!(lines[0], "line 1");
        assert_eq!(highlight, Some(1));
    }

    #[test]
    fn preview_clamps_the_window_at_the_end() {
        let text = preview_text(1, 100);
        let (lines, highlight) = rows_of(&text, Some(98), 10);
        assert_eq!(lines.len(), 10);
        assert_eq!(lines[0], "line 91");
        assert_eq!(lines[9], "line 100");
        assert_eq!(highlight, Some(7));
        assert_eq!(lines[7], "line 98");
    }

    #[test]
    fn preview_centers_within_a_window_that_starts_later() {
        // The text starts at line 40, so the target is the eleventh row of it.
        let text = preview_text(40, 21);
        let (lines, highlight) = rows_of(&text, Some(50), 4);
        assert_eq!(lines[0], "line 48");
        assert_eq!(highlight, Some(2));
        assert_eq!(lines[2], "line 50");
    }

    #[test]
    fn preview_target_outside_the_text_starts_at_its_top() {
        let text = preview_text(1, 5);
        let (lines, highlight) = rows_of(&text, Some(50), 3);
        assert_eq!(lines, vec!["line 1", "line 2", "line 3"]);
        assert_eq!(highlight, None);
    }

    #[test]
    fn preview_truncates_long_lines_by_default() {
        let text = PreviewText::new("abcdefghij\nxy\n".into(), 1, None);
        assert_eq!(
            texts(preview_rows(&text, None, 4, 5, false).0),
            vec!["abcd", "xy"]
        );
    }

    #[test]
    fn preview_wraps_long_lines_when_asked() {
        let text = PreviewText::new("abcdefghij\nxy\n".into(), 1, None);
        assert_eq!(
            texts(preview_rows(&text, None, 4, 5, true).0),
            vec!["abcd", "efgh", "ij", "xy"]
        );
    }

    #[test]
    fn preview_highlights_the_first_wrapped_row_of_the_target() {
        let text = PreviewText::new("abcdefgh\nXY\nZ\n".into(), 1, None);
        let (rows, highlight) = preview_rows(&text, Some(2), 4, 10, true);
        assert_eq!(texts(rows), vec!["abcd", "efgh", "XY", "Z"]);
        assert_eq!(highlight, Some(2));
        // Truncated, the same target is one row.
        let (rows, highlight) = preview_rows(&text, Some(2), 4, 10, false);
        assert_eq!(texts(rows), vec!["abcd", "XY", "Z"]);
        assert_eq!(highlight, Some(1));
    }

    #[test]
    fn preview_cut_keeps_whole_wide_glyphs() {
        assert_eq!(cut_cells("漢字abc", 3), "漢");
        assert_eq!(cut_cells("abc", 0), "");
    }
}
