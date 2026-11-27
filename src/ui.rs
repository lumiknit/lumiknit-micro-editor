use crate::{
    app::{App, Confirm, GotoInput, Menu, Popup, Prompt},
    buffer::{Buffer, cell_width},
    config::StatusItem,
    diff::LineChange,
    keymap::Command,
    layout::{LineLayout, LineNumbers, Viewport, VisibleRow, VisualRow},
    search::{MatchStyle, Search},
    syntax::Highlight,
    theme::TextStyle,
};
use crossterm::{
    QueueableCommand,
    cursor::{Hide, MoveTo, Show},
    style::{Attribute, Print, SetAttribute},
    terminal::{self, Clear, ClearType},
};
use lsp_types::{Diagnostic, DiagnosticSeverity};
use std::{
    io::{self, Write},
    ops::Range,
    rc::Rc,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Style {
    #[default]
    Plain,
    Dim,
    Reverse,
    SearchMatch,
    SearchCurrent,
    Syntax(TextStyle),
}

#[derive(PartialEq, Eq)]
struct Span {
    style: Style,
    text: String,
}

#[derive(Default, PartialEq, Eq)]
struct Row {
    spans: Vec<Span>,
    cells: usize,
}

impl Row {
    fn fill_aligned(
        &mut self,
        left: &str,
        right: Option<&str>,
        width: usize,
        style: Style,
    ) -> usize {
        if let Some(right) = right.filter(|right| !right.is_empty()) {
            let cells = unicode_width::UnicodeWidthStr::width(right);
            if left.is_empty() && cells > width {
                return self.fill(right, width, style);
            }
            let gap = if left.is_empty() { 0 } else { 2 };
            if cells + gap < width || (left.is_empty() && cells <= width) {
                let written = self.fill(left, width - cells - gap, style);
                self.spaces(gap, style);
                self.fill(right, cells, style);
                return written;
            }
        }
        self.fill(left, width, style)
    }

    fn push(&mut self, text: &str, cells: usize, style: Style) {
        if cells == 0 {
            return;
        }
        if let Some(span) = self.spans.last_mut().filter(|span| span.style == style) {
            span.text.push_str(text);
        } else {
            self.spans.push(Span {
                text: text.into(),
                style,
            });
        }
        self.cells += cells;
    }

    fn spaces(&mut self, cells: usize, style: Style) {
        self.push(&" ".repeat(cells), cells, style);
    }

    fn fill(&mut self, text: &str, width: usize, style: Style) -> usize {
        let mut column = 0;
        for glyph in text.graphemes(true) {
            let cells = cell_width(glyph, column, 4);
            if column + cells > width {
                break;
            }
            self.glyph(glyph, cells, style, false);
            column += cells;
        }
        self.spaces(width - column, style);
        column
    }

    fn glyph(&mut self, glyph: &str, cells: usize, style: Style, clipped: bool) {
        if glyph == "\t" || clipped {
            self.spaces(cells, style);
        } else if glyph.chars().any(char::is_control) {
            self.push("�", cells, style);
        } else if unicode_width::UnicodeWidthStr::width(glyph) == 0 {
            self.push("◌", cells, style);
        } else {
            self.push(glyph, cells, style);
        }
    }

    fn write(&self, out: &mut impl Write) -> io::Result<()> {
        for span in &self.spans {
            match span.style {
                Style::Plain => {
                    out.queue(SetAttribute(Attribute::Reset))?;
                }
                Style::Dim => {
                    out.queue(SetAttribute(Attribute::Reset))?
                        .queue(SetAttribute(Attribute::Dim))?;
                }
                Style::Reverse => {
                    out.queue(SetAttribute(Attribute::Reset))?
                        .queue(SetAttribute(Attribute::Reverse))?;
                }
                Style::SearchMatch | Style::SearchCurrent => {
                    out.queue(SetAttribute(Attribute::Reset))?
                        .queue(SetAttribute(Attribute::Underlined))?;
                    if span.style == Style::SearchCurrent {
                        out.queue(SetAttribute(Attribute::Reverse))?;
                    }
                }
                Style::Syntax(style) => style.write(out)?,
            }
            out.queue(Print(&span.text))?;
        }
        out.queue(SetAttribute(Attribute::Reset))?;
        Ok(())
    }
}

#[derive(Default, PartialEq, Eq)]
struct ScreenRow {
    body: Rc<Row>,
    popup: Option<(u16, Row)>,
}

struct Frame {
    size: (u16, u16),
    rows: Vec<ScreenRow>,
    cursor: Option<(u16, u16)>,
    body_source: Option<BodySource>,
    viewport: Viewport,
}

struct BodySource {
    geometry: BodyGeometry,
    layouts: Vec<(VisualRow, Rc<LineLayout>)>,
    highlights: Option<Rc<[Highlight]>>,
    diagnostics: Option<Rc<Vec<Diagnostic>>>,
}

#[derive(PartialEq, Eq)]
struct BodyGeometry {
    relative_to: Option<usize>,
    number_width: usize,
    gutter: bool,
    dirty: bool,
    markers: bool,
    text_width: usize,
    left: usize,
}

impl BodySource {
    fn matches(&self, other: &Self) -> bool {
        self.geometry == other.geometry
            && self.highlights == other.highlights
            && match (&self.diagnostics, &other.diagnostics) {
                (None, None) => true,
                (Some(current), Some(previous)) => Rc::ptr_eq(current, previous),
                _ => false,
            }
            && self.layouts.len() == other.layouts.len()
            && self
                .layouts
                .iter()
                .zip(&other.layouts)
                .all(|((old_index, old), (index, line))| {
                    old_index == index && Rc::ptr_eq(old, line)
                })
    }
}

#[derive(Default)]
pub struct Renderer {
    previous: Option<Frame>,
}

impl Renderer {
    pub fn position_at(&self, column: u16, row: u16) -> Option<usize> {
        let frame = self.previous.as_ref()?;
        if row >= frame.size.1 - 1 || column >= frame.size.0 {
            return None;
        }
        frame.viewport.position_at(column.into(), row.into())
    }

    pub fn draw(&mut self, out: &mut impl Write, app: &mut App) -> io::Result<()> {
        let (width, height) = terminal::size()?;
        if width == 0 || height == 0 {
            return Ok(());
        }
        let frame = Frame::build(app, width, height, self.previous.as_ref());
        let force = std::mem::take(&mut app.redraw);
        self.present(out, frame, force)
    }

    fn present(&mut self, out: &mut impl Write, frame: Frame, force: bool) -> io::Result<()> {
        let previous = self
            .previous
            .as_ref()
            .filter(|last| !force && last.size == frame.size);
        if previous.is_none() {
            out.queue(Hide)?
                .queue(SetAttribute(Attribute::Reset))?
                .queue(Clear(ClearType::All))?;
        }
        let mut wrote = previous.is_none();
        for (index, row) in frame.rows.iter().enumerate() {
            if previous.is_some_and(|last| last.rows[index] == *row) {
                continue;
            }
            let y = index as u16;
            out.queue(MoveTo(0, y))?;
            if previous.is_some() {
                out.queue(SetAttribute(Attribute::Reset))?
                    .queue(Clear(ClearType::CurrentLine))?;
            }
            row.body.write(out)?;
            if let Some((x, popup)) = &row.popup {
                out.queue(MoveTo(*x, y))?;
                popup.write(out)?;
            }
            wrote = true;
        }
        let last_cursor = previous.and_then(|last| last.cursor);
        if frame.cursor != last_cursor || (wrote && frame.cursor.is_some()) {
            if let Some((x, y)) = frame.cursor {
                out.queue(MoveTo(x, y))?;
                if last_cursor.is_none() {
                    out.queue(Show)?;
                }
            } else {
                out.queue(Hide)?;
            }
            wrote = true;
        }
        if wrote {
            out.flush()?;
        }
        self.previous = Some(frame);
        Ok(())
    }
}

impl Frame {
    fn build(app: &mut App, width: u16, height: u16, previous: Option<&Self>) -> Self {
        let cursor_in = app.cursor_in();
        let diagnostics = app.diagnostics().map(|(_, items)| items);
        let (buffer, view, options, syntax, search) = app.view_parts();
        let focus = search.and_then(Search::focus);
        let head = focus.unwrap_or(buffer.selections()[0].head);
        let current_line = buffer.text().char_to_line(head);
        let column = buffer.cell_column(head);
        let edit_rows = height - 1 - u16::from(search.is_some() && height > 1);
        let viewport = Viewport::build(
            buffer,
            view,
            width.into(),
            edit_rows.into(),
            options,
            cursor_in,
            focus,
        );
        let highlights = syntax.and_then(|syntax| {
            let first = viewport.rows.first()?.index.line;
            let last = viewport.rows.last()?.index.line;
            syntax.highlights(buffer.text(), first..last + 1)
        });
        let mut frame = Self {
            size: (width, height),
            rows: (0..height).map(|_| ScreenRow::default()).collect(),
            cursor: viewport.cursor.map(|(x, y)| (x as u16, y as u16)),
            body_source: None,
            viewport,
        };
        let viewport = &frame.viewport;

        let selections = if search.is_some() {
            &[]
        } else {
            buffer.selections()
        };
        let mut ranges: Vec<_> = selections
            .iter()
            .map(|selection| selection.range())
            .filter(|range| !range.is_empty())
            .collect();
        ranges.sort_unstable_by_key(|range| range.start);
        let mut secondary: Vec<_> = selections
            .iter()
            .skip(1)
            .map(|selection| selection.head)
            .collect();
        secondary.sort_unstable();
        if search.is_none() && ranges.is_empty() && secondary.is_empty() {
            frame.body_source = Some(BodySource {
                geometry: BodyGeometry {
                    relative_to: (options.line_numbers == LineNumbers::Relative)
                        .then_some(current_line),
                    number_width: viewport.number_width,
                    gutter: viewport.gutter,
                    dirty: buffer.dirty(),
                    markers: viewport.markers,
                    text_width: viewport.text_width,
                    left: viewport.left,
                },
                layouts: viewport
                    .rows
                    .iter()
                    .map(|row| (row.index, row.line.clone()))
                    .collect(),
                highlights: highlights.clone(),
                diagnostics: diagnostics.clone(),
            });
        }
        let reusable = previous.filter(|last| {
            last.size == frame.size
                && last
                    .body_source
                    .as_ref()
                    .zip(frame.body_source.as_ref())
                    .is_some_and(|(old, new)| old.matches(new))
        });
        if let Some(last) = reusable {
            for (next, old) in frame
                .rows
                .iter_mut()
                .zip(&last.rows)
                .take(usize::from(edit_rows))
            {
                next.body = old.body.clone();
            }
        } else {
            let paint = EditorRows {
                buffer,
                viewport,
                current_line,
                numbers: options.line_numbers,
                ranges,
                secondary,
                highlights: highlights.as_deref().unwrap_or_default(),
                search,
                diagnostics: diagnostics.as_deref().map_or(&[], Vec::as_slice),
            };
            for (y, visual) in viewport.rows.iter().enumerate() {
                frame.rows[y].body = Rc::new(paint.row(visual));
            }
        }

        frame.rows[usize::from(edit_rows)].body =
            Rc::new(status_row(app, current_line, column, width.into()));
        if let Some(search) = app.search.as_ref() {
            let y = height - 1;
            let (row, cursor) = search_row(search, width.into());
            frame.rows[usize::from(y)].body = Rc::new(row);
            frame.cursor = Some((cursor, y));
        }
        if let Some(popup) = app.popup.as_ref() {
            frame.cursor = draw_popup(&mut frame.rows[..usize::from(edit_rows)], app, popup, width);
        }
        frame
    }
}

fn search_row(search: &Search, width: usize) -> (Row, u16) {
    let hint = if let Some(error) = &search.error {
        error.clone()
    } else {
        let (picked, total) = search.counts();
        format!("{picked}/{total} selected  ↵ Add  ⇧↵/⌃A All  Tab Skip  Esc Done")
    };
    let hint_width = hint.width() + 2;
    let (input_width, hint) = if hint_width <= width.saturating_sub(12) {
        (width - hint_width, hint)
    } else {
        let (picked, total) = search.counts();
        let brief = if search.error.is_some() {
            "Invalid regex".into()
        } else {
            format!("{picked}/{total}")
        };
        if brief.width() + 2 <= width.saturating_sub(9) {
            (width - brief.width() - 2, brief)
        } else {
            (width, String::new())
        }
    };
    let input = prompt_text(&search.input, input_width);
    let mut row = Row::default();
    let written = row.fill_aligned(&input, Some(&hint), width, Style::Plain);
    (row, written.min(input_width - 1) as u16)
}

fn status_row(app: &App, current_line: usize, column: usize, width: usize) -> Row {
    let buffer = app.buffer();
    let render = |items: &[StatusItem], full_path: bool| {
        items
            .iter()
            .filter_map(|item| {
                Some(match item {
                    StatusItem::File | StatusItem::Path => {
                        let name = buffer.path.as_ref().map_or_else(
                            || "[scratch]".into(),
                            |path| {
                                if full_path && matches!(item, StatusItem::Path) {
                                    path.to_string_lossy()
                                } else {
                                    path.file_name()
                                        .unwrap_or(path.as_os_str())
                                        .to_string_lossy()
                                }
                            },
                        );
                        let marker = if buffer.dirty() { " *" } else { "" };
                        format!("{name}{marker}")
                    }
                    StatusItem::Pos => {
                        let count = buffer.selections().len();
                        let multi = if count > 1 {
                            format!("  {count} cursors")
                        } else {
                            String::new()
                        };
                        format!("{}:{}{multi}", current_line + 1, column + 1)
                    }
                    StatusItem::IndentStyle => {
                        let indent = buffer.indentation();
                        format!(
                            "{} {}",
                            if indent.tabs { "Tab" } else { "Spc" },
                            indent.width
                        )
                    }
                    StatusItem::Palette => app.shortcut(Command::Palette)?.to_owned(),
                    StatusItem::GotoPalette => {
                        format!("{} Go to", app.shortcut(Command::GotoPalette)?)
                    }
                    StatusItem::Help => format!("{} Help", app.shortcut(Command::Help)?),
                })
            })
            .collect::<Vec<_>>()
    };
    let (left_items, right_items) = app.status_items();
    let render_left = |full_path| {
        if app.message.is_empty() {
            render(left_items, full_path).join("  ")
        } else {
            app.message.clone()
        }
    };
    let path_requested = left_items
        .iter()
        .chain(right_items)
        .any(|item| matches!(item, StatusItem::Path));
    let mut left = render_left(path_requested);
    let mut right_items_rendered = render(right_items, path_requested);
    let mut right = right_items_rendered.join("  ");
    let gap = |left: &str, right: &str| {
        if left.is_empty() || right.is_empty() {
            0
        } else {
            2
        }
    };
    if path_requested && left.width() + gap(&left, &right) + right.width() > width {
        left = render_left(false);
        right_items_rendered = render(right_items, false);
    }
    let mut remaining = right_items_rendered.as_slice();
    let left_width = unicode_width::UnicodeWidthStr::width(left.as_str());
    let gap = if left.is_empty() { 0 } else { 2 };
    let mut right_width = remaining
        .iter()
        .map(|item| unicode_width::UnicodeWidthStr::width(item.as_str()))
        .sum::<usize>()
        + 2 * remaining.len().saturating_sub(1);
    while remaining.len() > 1 && left_width + gap + right_width > width {
        right_width -= unicode_width::UnicodeWidthStr::width(remaining[0].as_str()) + 2;
        remaining = &remaining[1..];
    }
    right = remaining.join("  ");
    let mut row = Row::default();
    row.fill_aligned(&left, Some(&right), width, Style::Reverse);
    row
}

struct EditorRows<'a> {
    buffer: &'a Buffer,
    viewport: &'a Viewport,
    current_line: usize,
    numbers: LineNumbers,
    ranges: Vec<Range<usize>>,
    secondary: Vec<usize>,
    highlights: &'a [Highlight],
    search: Option<&'a Search>,
    diagnostics: &'a [Diagnostic],
}

impl EditorRows<'_> {
    fn row(&self, visual: &VisibleRow) -> Row {
        let mut row = Row::default();
        let viewport = self.viewport;
        let line = &visual.line;
        let line_number = visual.index.line;
        let segment = visual.index.segment;
        if viewport.gutter {
            let mark = if segment == 0 {
                self.buffer
                    .line_diff()
                    .and_then(|diff| diff.change_at(line_number))
            } else {
                None
            };
            let diagnostic = if segment == 0 {
                let first = self
                    .diagnostics
                    .partition_point(|item| (item.range.start.line as usize) < line_number);
                self.diagnostics[first..]
                    .iter()
                    .take_while(|diagnostic| diagnostic.range.start.line as usize == line_number)
                    .map(|diagnostic| {
                        match diagnostic.severity.unwrap_or(DiagnosticSeverity::ERROR) {
                            DiagnosticSeverity::ERROR => (0, "E"),
                            DiagnosticSeverity::WARNING => (1, "W"),
                            DiagnosticSeverity::INFORMATION => (2, "I"),
                            _ => (3, "H"),
                        }
                    })
                    .min()
            } else {
                None
            };
            let symbol = diagnostic.map_or_else(
                || match mark {
                    Some(LineChange::Added) => "+",
                    Some(LineChange::Modified) => "~",
                    Some(LineChange::Deleted) => "−",
                    None => " ",
                },
                |(_, symbol)| symbol,
            );
            row.push(symbol, 1, Style::Plain);
        }
        if viewport.number_width != 0 {
            if segment == 0 {
                let number = match self.numbers {
                    LineNumbers::Relative => line_number.abs_diff(self.current_line),
                    _ => line_number + 1,
                };
                row.push(
                    &format!("{number:>width$} ", width = viewport.number_width),
                    viewport.number_width + 1,
                    Style::Dim,
                );
            } else {
                row.spaces(viewport.number_width + 1, Style::Plain);
            }
        }
        let left = viewport.left;
        let right = left + viewport.text_width;
        let last_segment = segment + 1 == line.segments.len();
        if viewport.markers {
            let left_mark = if segment != 0 {
                "↪"
            } else if left > 0 && !line.glyphs.is_empty() {
                "‹"
            } else {
                " "
            };
            row.push(left_mark, 1, Style::Dim);
        }

        let glyphs = &line.glyphs[line.segments[segment].clone()];
        let begin = glyphs.partition_point(|glyph| glyph.column + glyph.width <= left);
        let first_position = glyphs.get(begin).map_or(line.end, |glyph| glyph.position);
        let mut selected = self
            .ranges
            .partition_point(|range| range.end <= first_position);
        let mut syntax = self
            .highlights
            .partition_point(|highlight| highlight.range.end <= first_position);
        let mut painted = 0;
        for glyph in glyphs[begin..]
            .iter()
            .take_while(|glyph| glyph.column < right)
        {
            while self
                .ranges
                .get(selected)
                .is_some_and(|range| range.end <= glyph.position)
            {
                selected += 1;
            }
            let highlighted = self
                .ranges
                .get(selected)
                .is_some_and(|range| range.start < glyph.position + glyph.characters)
                || self.secondary.binary_search(&glyph.position).is_ok();
            while self
                .highlights
                .get(syntax)
                .is_some_and(|highlight| highlight.range.end <= glyph.position)
            {
                syntax += 1;
            }
            let found = self.search.and_then(|search| {
                search.style_at(glyph.position, glyph.position + glyph.characters)
            });
            let style = match found {
                Some(MatchStyle::Current) => Style::SearchCurrent,
                Some(MatchStyle::Picked) => Style::Reverse,
                Some(MatchStyle::Preview) => Style::SearchMatch,
                None if highlighted => Style::Reverse,
                None => self
                    .highlights
                    .get(syntax)
                    .filter(|highlight| highlight.range.start < glyph.position + glyph.characters)
                    .map_or(Style::Plain, |highlight| Style::Syntax(highlight.style)),
            };
            let width = (glyph.column + glyph.width).min(right) - glyph.column.max(left);
            row.glyph(
                &line.text[glyph.bytes.clone()],
                width,
                style,
                glyph.clipped || width != glyph.width,
            );
            painted += width;
        }

        let end_cell = line.end_column(segment);
        let search_end = self
            .search
            .and_then(|search| search.style_at(line.end, line.end + 1));
        let line_end_highlighted = last_segment
            && end_cell >= left
            && end_cell <= right
            && (self
                .ranges
                .get(self.ranges.partition_point(|range| range.end <= line.end))
                .is_some_and(|range| range.contains(&line.end))
                || self.secondary.binary_search(&line.end).is_ok()
                || search_end.is_some());
        let end_style = match search_end {
            Some(MatchStyle::Current) => Style::SearchCurrent,
            Some(MatchStyle::Preview) => Style::SearchMatch,
            _ => Style::Reverse,
        };
        if painted < viewport.text_width && line_end_highlighted {
            row.spaces(1, end_style);
            painted += 1;
        }
        if viewport.markers {
            row.spaces(viewport.text_width - painted, Style::Plain);
            let mark = if !last_segment {
                "↩"
            } else if end_cell > right {
                "›"
            } else {
                " "
            };
            let style = if line_end_highlighted && end_cell == right {
                end_style
            } else {
                Style::Dim
            };
            row.push(mark, 1, style);
        }
        row
    }
}

fn draw_popup(
    screen: &mut [ScreenRow],
    app: &App,
    popup: &Popup,
    screen_width: u16,
) -> Option<(u16, u16)> {
    let screen_rows = screen.len();
    if screen_rows == 0 {
        return None;
    }
    let goto = match popup {
        Popup::Menu { kind, input, .. } => kind.goto_input(input),
        _ => None,
    };
    let corner_width = match popup {
        Popup::Keys(hints) => Some(
            hints
                .iter()
                .map(|hint| hint.width() + 2)
                .max()
                .unwrap_or(0)
                .max("Pending key sequence".width())
                + 2,
        ),
        Popup::Text {
            kind: Prompt::GotoLine,
            ..
        } => Some(28),
        Popup::Menu {
            kind: Menu::Goto { .. } | Menu::Buffers,
            ..
        } => match goto {
            Some(GotoInput::Command(_)) => None,
            Some(GotoInput::Line { file: "", .. }) => Some(28),
            Some(GotoInput::Line { .. }) => Some(48),
            _ => Some(56),
        },
        _ => None,
    };
    let margin = if corner_width.is_none() && screen_width >= 10 {
        4
    } else {
        0
    };
    let width = (screen_width - margin).min(corner_width.unwrap_or(76).min(76) as u16);
    let framed = width >= 6 && screen_rows >= 5;
    let border = usize::from(framed);
    let inner_width = usize::from(width) - 2 * border;
    let x = if corner_width.is_some() {
        screen_width - width
    } else {
        (screen_width - width) / 2
    };
    let y = if corner_width.is_some() {
        0
    } else {
        (screen_rows / 5).min(screen_rows.saturating_sub(3 + 2 * border))
    };
    let space = screen_rows - y - 2 * border;
    let mut rows = Vec::new();
    let mut input_row = None;
    let title = match popup {
        Popup::Keys(_) => "Pending key sequence",
        Popup::Text { kind, .. } => kind.label(),
        Popup::Confirm(kind) => kind.label(),
        Popup::Menu { kind, .. } => match goto {
            Some(GotoInput::Command(_)) => "Command palette",
            Some(GotoInput::Line { file: "", .. }) => "Go to line",
            Some(GotoInput::Line { .. }) => "Go to file and line",
            _ => kind.label(),
        },
    };
    if !framed && (space > 1 || matches!(popup, Popup::Confirm(_))) {
        rows.push((title.to_owned(), None, true));
    }
    match popup {
        Popup::Keys(hints) => {
            rows.extend(hints.iter().map(|hint| (format!(" {hint}"), None, false)));
            rows.push((" Backspace  Cancel".into(), None, false));
        }
        Popup::Text { input, .. } => {
            input_row = Some(rows.len());
            rows.push((prompt_text(input, inner_width), None, false));
        }
        Popup::Confirm(kind) => {
            let row = if matches!(kind, Confirm::CloseBuffer) {
                " s  Save and close    y  Discard    Esc  Cancel"
            } else {
                " y  Confirm    Esc  Cancel"
            };
            rows.push((row.into(), None, false));
        }
        Popup::Menu {
            kind,
            input,
            selected,
        } => {
            input_row = Some(rows.len());
            let shown = match goto {
                Some(GotoInput::Command(query)) => query,
                _ => input,
            };
            rows.push((prompt_text(shown, inner_width), None, false));
            let count = space.saturating_sub(rows.len()).min(10);
            let items = app.menu_items(kind, input);
            let no_matches = items.is_empty();
            let first = selected.saturating_sub(count.saturating_sub(1));
            rows.extend(items.into_iter().enumerate().skip(first).take(count).map(
                |(index, item)| {
                    (
                        format!(" {}", item.text),
                        item.shortcut.map(|shortcut| format!("{shortcut} ")),
                        index == *selected,
                    )
                },
            ));
            if no_matches && !matches!(goto, Some(GotoInput::Line { file: "", .. })) {
                rows.push((" No matches".into(), None, false));
            }
        }
    }
    let y = if corner_width.is_some() {
        space - rows.len().min(space)
    } else {
        y
    };
    let rule = "─".repeat(inner_width);
    if framed {
        let mut row = Row::default();
        let title = format!(" {title} ");
        let title_width = title.width().min(inner_width - 2);
        row.push("┌─", 2, Style::Plain);
        row.fill(&title, title_width, Style::Plain);
        let rest = inner_width - 1 - title_width;
        row.push(&"─".repeat(rest), rest, Style::Plain);
        row.push("┐", 1, Style::Plain);
        screen[y].popup = Some((x, row));
    }
    let mut cursor = None;
    let mut bottom = y + border;
    for (index, (text, shortcut, selected)) in rows.into_iter().take(space).enumerate() {
        let mut row = Row::default();
        if framed {
            row.push("│", 1, Style::Plain);
        }
        let written = row.fill_aligned(
            &text,
            shortcut.as_deref(),
            inner_width,
            if selected {
                Style::Reverse
            } else {
                Style::Plain
            },
        );
        if framed {
            row.push("│", 1, Style::Plain);
        }
        screen[bottom].popup = Some((x, row));
        if input_row == Some(index) {
            cursor = Some((
                x + (border + written.min(inner_width - 1)) as u16,
                bottom as u16,
            ));
        }
        bottom += 1;
    }
    if framed {
        let mut row = Row::default();
        row.push(&format!("└{rule}┘"), width.into(), Style::Plain);
        screen[bottom].popup = Some((x, row));
    }
    cursor
}

fn prompt_text(input: &str, width: usize) -> String {
    let mut cells = 0;
    let mut start = input.len();
    for (offset, glyph) in input.grapheme_indices(true).rev() {
        let size = cell_width(glyph, 0, 4);
        if cells + size > width.saturating_sub(3) {
            break;
        }
        cells += size;
        start = offset;
    }
    format!("> {}", &input[start..])
}
