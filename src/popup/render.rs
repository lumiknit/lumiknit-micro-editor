//! Draws popups. Every popup builds its lines and calls [`frame`], which draws the box, the
//! title, the rows, the optional preview pane, and the scrollbar. The layouts differ only in
//! where the box goes: centered, in the top-right corner, beside the cursor, or as the
//! finder that fills the screen.

use super::{Anchor, Confirm, Doc, Keys, LineInput, Row as ListRow, TAB_WIDTH, input::View};
use crate::{
    app::{Completion, files::FileKind},
    search::Search,
    text::cell_width,
    textutil::display_width,
    theme::Theme,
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
    theme
        .style("ui.popup.hint")
        .map_or(Style::Dim, Style::Themed)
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

/// The preview pane beside a list: its width, and one text line per row.
pub struct Preview {
    pub width: usize,
    pub lines: Vec<String>,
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
        let title_style = theme.style("ui.popup.title").map_or(Style::Plain, Style::Themed);
        row.push("┌─", 2, Style::Plain);
        row.fill(&title_text, title_width, title_style);
        let rest = inner_width.saturating_sub(1 + title_width);
        row.push(&"─".repeat(rest), rest, Style::Plain);
        row.push("┐", 1, Style::Plain);
        overlay.push(OverlayRow::text(row));
    }
    let mut cursor = None;
    let preview_lines = preview.as_ref().map(|pane| &pane.lines);
    for (index, line) in lines.into_iter().enumerate() {
        let mut row = Row::default();
        if framed {
            row.push("│", 1, Style::Plain);
        }
        // The selected row keeps its reverse highlight; other file rows get their color.
        let style = if line.selected {
            Style::Reverse
        } else if let Some(kind) = line.kind {
            theme
                .style(kind.scope())
                .map_or(Style::Plain, Style::Themed)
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
            None => {
                row.fill_aligned(&line.text, line.shortcut.as_deref(), list_width, style);
                None
            }
        };
        if let Some(lines) = preview_lines {
            row.push("│ ", 2, Style::Dim);
            row.fill(
                lines.get(index).map_or("", String::as_str),
                preview_width.saturating_sub(2),
                Style::Plain,
            );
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
    let preview_width = if finder && inner_width >= 76 {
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
    /// Text of the selected row's preview, shown beside the list in a wide finder.
    pub preview: Option<Rc<str>>,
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
    if !geo.framed && geo.space > 1 {
        lines.push(Line {
            text: view.title.clone(),
            ..Line::default()
        });
    }
    lines.push(input_line(view.input, " ", view.count.as_deref(), geo.list_width));
    if view.finder && geo.framed && geo.space > 2 {
        lines.push(Line {
            text: "─".repeat(geo.list_width),
            ..Line::default()
        });
    }
    let count = geo
        .space
        .saturating_sub(lines.len())
        .min(if view.finder { usize::MAX } else { 10 });
    let preview_lines = match (&view.preview, geo.preview_width) {
        (Some(text), width) if width != 0 => {
            wrapped_lines(text, width.saturating_sub(3), geo.space)
        }
        _ => Vec::new(),
    };
    let preview = (geo.preview_width != 0).then(|| Preview {
        width: geo.preview_width,
        lines: preview_lines,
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
    if !geo.framed && geo.space > 1 {
        lines.push(Line {
            text: keys.title.clone(),
            ..Line::default()
        });
    }
    lines.extend(keys.hints.iter().map(|hint| Line {
        text: format!(" {hint}"),
        hint: true,
        ..Line::default()
    }));
    lines.push(Line {
        text: " Esc  Cancel".into(),
        hint: true,
        ..Line::default()
    });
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
pub fn prompt_overlay(editor: Rect, theme: &Theme, title: &str, input: &LineInput) -> Option<Overlay> {
    if editor.height == 0 {
        return None;
    }
    let geo = geometry(editor, None, false);
    let mut lines = Vec::new();
    if !geo.framed && geo.space > 1 {
        lines.push(Line {
            text: title.to_owned(),
            ..Line::default()
        });
    }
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
        format!("↵ Next  ⇧↵ Previous  ↑↓ Move  {} Mark  ⌥↵ All  Esc Done", search.mark_key)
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
            if !geo.framed && geo.space > 1 {
                lines.push(Line {
                    text: doc.title.to_owned(),
                    ..Line::default()
                });
            }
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

/// Hover card under the cursor, or over it when the space above is larger.
fn card_overlay(editor: Rect, cursor: (u16, u16), theme: &Theme, text: &str) -> Option<Overlay> {
    let above = usize::from(cursor.1.saturating_sub(editor.y));
    let below = usize::from(editor.height).saturating_sub(above + 1);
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
    let body_style = theme.style("ui.completion").map_or(Style::Plain, Style::Themed);
    let border_style = theme
        .style("ui.completion.border")
        .map_or(Style::Plain, Style::Themed);
    let mut rows = vec![edge_row('┌', '┐', width, border_style)];
    for line in &lines {
        let mut paint = Row::default();
        paint.push("│", 1, border_style);
        paint.fill(&format!(" {line}"), width - 2, body_style);
        paint.push("│", 1, border_style);
        rows.push(OverlayRow::text(paint));
    }
    rows.push(edge_row('└', '┘', width, border_style));
    Some(Overlay::plain(
        Rect {
            x: cursor
                .0
                .min((editor.x + editor.width).saturating_sub(width as u16)),
            y: if place_above {
                cursor.1.saturating_sub(height as u16)
            } else {
                cursor.1 + 1
            },
            width: width as u16,
            height: height as u16,
        },
        rows,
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
    let above = usize::from(cursor.1.saturating_sub(editor.y));
    let below = usize::from(editor.height).saturating_sub(above + 1);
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
    let themed = |scope| theme.style(scope).map_or(Style::Plain, Style::Themed);
    let body_style = themed("ui.completion");
    let selected_style = themed("ui.completion.selected");
    let border_style = themed("ui.completion.border");
    let doc_style = themed("ui.completion.documentation");
    let width_with_docs = width + doc_width;
    let mut rows = list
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
    if border != 0 {
        rows.insert(0, edge_row('┌', '┐', width_with_docs, border_style));
        rows.push(edge_row('└', '┘', width_with_docs, border_style));
    }
    Some(Overlay {
        rect: Rect {
            x: cursor.0.min(
                (editor.x + editor.width).saturating_sub(width_with_docs as u16),
            ),
            y: if place_above {
                cursor.1.saturating_sub((height + 2 * border) as u16)
            } else {
                cursor.1 + 1
            },
            width: width_with_docs as u16,
            height: (height + 2 * border) as u16,
        },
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

/// Wraps `text` to `width` cells, one line per source line, at most `limit` lines.
pub fn wrapped_lines(text: &str, width: usize, limit: usize) -> Vec<String> {
    let mut output = Vec::new();
    for line in text.lines() {
        let mut current = String::new();
        let mut cells = 0;
        for glyph in line.graphemes(true) {
            let size = cell_width(glyph, cells, TAB_WIDTH);
            if cells + size > width {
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
    use super::{LineInput, Row, Style, input_line, list_window, paint_input};
    use crate::popup::input::Motion;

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
}
