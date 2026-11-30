use super::screen::{Row, Style};
use crate::{
    app::PaneRender,
    buffer::{Buffer, Selection},
    diff::{LineChange, LineDiff},
    layout::{GutterOptions, LineNumbers, Viewport, VisibleRow},
    lsp::{Diagnostics, Severity},
    search::{MatchStyle, Search},
    syntax::Highlight,
    text::{Glyph, LineLayout},
    theme::{TextStyle, Theme, Underline},
};
use std::{cell::RefCell, ops::Range, rc::Rc};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Geometry {
    pub width: usize,
    pub number_width: usize,
    pub diagnostic_gutter: bool,
    pub diff_gutter: bool,
    pub markers: bool,
    pub text_width: usize,
    pub left: usize,
}

impl Geometry {
    pub fn new(viewport: &Viewport, width: usize) -> Self {
        Self {
            width,
            number_width: viewport.number_width,
            diagnostic_gutter: viewport.diagnostic_gutter,
            diff_gutter: viewport.diff_gutter,
            markers: viewport.markers,
            text_width: viewport.text_width,
            left: viewport.left,
        }
    }

    fn glyphs(self, row: &VisibleRow) -> &[Glyph] {
        let line = &row.line;
        let glyphs = &line.glyphs[line.segments[row.index.segment].clone()];
        let begin = glyphs.partition_point(|glyph| glyph.column + glyph.width <= self.left);
        let end = glyphs.partition_point(|glyph| glyph.column < self.left + self.text_width);
        &glyphs[begin..end]
    }

    fn end_visible(self, row: &VisibleRow) -> bool {
        row.index.segment + 1 == row.line.segments.len()
            && (self.left..=self.left + self.text_width)
                .contains(&row.line.end_column(row.index.segment))
    }
}

/// How far the bracket match looks from the cursor. Longer matches are not highlighted.
const BRACKET_SCAN_LIMIT: usize = 10_000;

pub(super) struct EditorRows<'a> {
    buffer: &'a Buffer,
    current_line: usize,
    numbers: LineNumbers,
    ranges: Vec<Range<usize>>,
    secondary: Vec<usize>,
    highlights: &'a [Highlight],
    search: Option<&'a Search>,
    diagnostics: Option<&'a Diagnostics>,
    aligned: bool,
    theme: &'a Theme,
    git_diff: Option<&'a LineDiff>,
    saved_diff: Option<&'a LineDiff>,
    gutter: &'a GutterOptions,
    /// The matched bracket pair of the primary cursor, and the style for it.
    brackets: Vec<Range<usize>>,
    bracket_style: Option<TextStyle>,
    /// Style of the spaces and tabs shown inside selections.
    whitespace_style: Option<TextStyle>,
    /// Style of the search matches the user marked.
    marked_style: Option<TextStyle>,
    /// Styles of the other search matches and of the current one.
    match_style: Option<TextStyle>,
    current_style: Option<TextStyle>,
    /// Reused for every row so that cache hits do not allocate.
    scratch: RefCell<RowInput>,
}

/// A gutter marker. Its glyph is looked up from the gutter options when painting,
/// so building a row input needs no string.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    Diagnostic(Severity),
    Change(LineChange),
}

impl Mark {
    fn glyph(self, gutter: &GutterOptions) -> &str {
        match self {
            Mark::Diagnostic(Severity::Error) => &gutter.error,
            Mark::Diagnostic(Severity::Warning) => &gutter.warning,
            Mark::Diagnostic(Severity::Info) => &gutter.info,
            Mark::Diagnostic(Severity::Hint) => &gutter.hint,
            Mark::Change(LineChange::Added) => &gutter.added,
            Mark::Change(LineChange::Modified) => &gutter.modified,
            Mark::Change(LineChange::Deleted) => &gutter.deleted,
        }
    }
}

/// The theme scope of a diagnostic severity.
fn diagnostic_scope(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "diagnostic.error",
        Severity::Warning => "diagnostic.warning",
        Severity::Info => "diagnostic.info",
        Severity::Hint => "diagnostic.hint",
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct RowInput {
    number: Option<usize>,
    diagnostic: Option<(Mark, Style)>,
    change: Option<(Mark, Style)>,
    selections: Vec<Range<usize>>,
    cursors: Vec<usize>,
    syntax: Vec<(Range<usize>, TextStyle)>,
    diagnostic_ranges: Vec<(Range<usize>, Underline)>,
    matches: Vec<(Range<usize>, MatchStyle)>,
    brackets: Vec<Range<usize>>,
    bracket_style: Option<TextStyle>,
    whitespace_style: Option<TextStyle>,
    marked_style: Option<TextStyle>,
    match_style: Option<TextStyle>,
    current_style: Option<TextStyle>,
}

pub(super) struct CachedRow {
    input: Rc<RowInput>,
    layout: Rc<LineLayout>,
    segment: usize,
    pub paint: Rc<Row>,
}

impl CachedRow {
    pub fn same_layout(&self, visual: &VisibleRow) -> bool {
        self.segment == visual.index.segment && Rc::ptr_eq(&self.layout, &visual.line)
    }
}

impl<'a> EditorRows<'a> {
    pub fn new(
        parts: &PaneRender<'a>,
        cursor_line: usize,
        highlights: &'a [Highlight],
        diagnostics: Option<&'a Diagnostics>,
    ) -> Self {
        let selections = if parts.search.is_some() {
            &[]
        } else {
            parts.selections
        };
        let ranges = Selection::ranges(selections);
        let mut secondary: Vec<_> = selections
            .iter()
            .skip(1)
            .map(|selection| selection.head)
            .collect();
        secondary.sort_unstable();
        let whitespace_style = parts.theme.style("ui.whitespace");
        let marked_style = parts.theme.style("ui.search.marked");
        let match_style = parts.theme.style("ui.search.match");
        let current_style = parts.theme.style("ui.search.current");
        let bracket_style = parts.theme.style("ui.bracket_match");
        let brackets = match (parts.search, bracket_style) {
            (None, Some(_)) => parts
                .buffer
                .cached_bracket_pair(BRACKET_SCAN_LIMIT)
                .map(|(open, close)| vec![open..open + 1, close..close + 1])
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        Self {
            brackets,
            bracket_style,
            whitespace_style,
            marked_style,
            match_style,
            current_style,
            buffer: parts.buffer,
            current_line: cursor_line,
            numbers: parts.options.line_numbers,
            ranges,
            secondary,
            highlights,
            search: parts.search,
            diagnostics,
            aligned: parts.aligned.is_some(),
            theme: parts.theme,
            git_diff: parts.git_diff,
            saved_diff: parts.saved_diff,
            gutter: &parts.options.gutter,
            scratch: RefCell::default(),
        }
    }

    pub fn row(
        &self,
        visual: &VisibleRow,
        geometry: Geometry,
        previous: Option<&CachedRow>,
    ) -> CachedRow {
        let mut input = self.scratch.borrow_mut();
        self.fill(visual, geometry, &mut input);
        if let Some(previous) = previous
            && previous.same_layout(visual)
            && *previous.input == *input
        {
            return CachedRow {
                input: previous.input.clone(),
                layout: previous.layout.clone(),
                segment: previous.segment,
                paint: previous.paint.clone(),
            };
        }
        let paint = input.paint(visual, geometry, self.gutter);
        CachedRow {
            input: Rc::new((*input).clone()),
            layout: visual.line.clone(),
            segment: visual.index.segment,
            paint: Rc::new(paint),
        }
    }

    /// Fills `input` for a row. Vectors are cleared and refilled, keeping their capacity.
    fn fill(&self, visual: &VisibleRow, geometry: Geometry, input: &mut RowInput) {
        let line = visual.index.line;
        let first_segment = visual.index.segment == 0;
        let numbered = first_segment && geometry.number_width != 0;
        input.number = numbered.then(|| match self.numbers {
            LineNumbers::Relative => line.abs_diff(self.current_line),
            _ => line + 1,
        });
        input.diagnostic = (geometry.diagnostic_gutter && first_segment)
            .then(|| self.diagnostic_mark(line))
            .flatten();
        input.change = geometry
            .diff_gutter
            .then(|| self.diff_mark(line, visual.change))
            .flatten();
        let glyphs = geometry.glyphs(visual);
        let end_visible = geometry.end_visible(visual);
        let start = visual.start
            + glyphs
                .first()
                .map_or(visual.line.end, |glyph| glyph.position);
        let end = visual.start
            + if end_visible {
                visual.line.end + 1
            } else {
                glyphs
                    .last()
                    .map_or(visual.line.end, |glyph| glyph.position + glyph.characters)
            };
        let clip = |range: &Range<usize>| {
            range.start.max(start).saturating_sub(visual.start)
                ..range.end.min(end).saturating_sub(visual.start)
        };
        input.selections.clear();
        if start < end {
            input.selections.extend(
                self.ranges[self.ranges.partition_point(|range| range.end <= start)..]
                    .iter()
                    .take_while(|range| range.start < end)
                    .map(clip),
            );
        }
        input.cursors.clear();
        input.cursors.extend(
            self.secondary[self.secondary.partition_point(|&head| head < start)..]
                .iter()
                .take_while(|&&head| head < end)
                .map(|&head| head.saturating_sub(visual.start)),
        );
        input.syntax.clear();
        if start < end {
            input.syntax.extend(
                self.highlights[self
                    .highlights
                    .partition_point(|highlight| highlight.range.end <= start)..]
                    .iter()
                    .take_while(|highlight| highlight.range.start < end)
                    .map(|highlight| (clip(&highlight.range), highlight.style)),
            );
        }
        input.matches.clear();
        if let Some(search) = self.search.filter(|_| start < end) {
            input.matches.extend(
                search
                    .matches_in(start, end)
                    .map(|(range, style)| (clip(&range), style)),
            );
        }
        input.diagnostic_ranges.clear();
        if let Some(items) = self.diagnostics
            && start < end
        {
            let mut ranges: Vec<_> = items
                .overlapping(start..end)
                .filter(|item| item.range.start < item.range.end)
                .filter_map(|item| {
                    let underline = self.diagnostic_underline(item.severity)?;
                    Some((item.severity, clip(&item.range), underline))
                })
                .collect();
            // Where diagnostics overlap, the most severe underline is the one drawn.
            ranges.sort_by_key(|(severity, _, _)| *severity);
            input.diagnostic_ranges.extend(
                ranges
                    .into_iter()
                    .map(|(_, range, underline)| (range, underline)),
            );
        }
        input.brackets.clear();
        input.brackets.extend(
            self.brackets
                .iter()
                .filter(|range| range.start < end && start < range.end)
                .map(clip),
        );
        input.bracket_style = self.bracket_style;
        input.whitespace_style = self.whitespace_style;
        input.marked_style = self.marked_style;
        input.match_style = self.match_style;
        input.current_style = self.current_style;
    }

    fn diagnostic_mark(&self, line: usize) -> Option<(Mark, Style)> {
        let text = self.buffer.text();
        let start = text.line_to_char(line);
        let end = if line + 1 < text.len_lines() {
            text.line_to_char(line + 1)
        } else {
            // Include a diagnostic at the end of the last line, even when it is empty.
            text.len_chars() + 1
        };
        let diagnostic = self
            .diagnostics?
            .starting_in(start..end)
            .iter()
            .map(|item| item.severity)
            .min()?;
        Some((
            Mark::Diagnostic(diagnostic),
            self.themed_mark(diagnostic_scope(diagnostic)),
        ))
    }

    /// The underline a diagnostic of this severity draws under its text, from the theme.
    fn diagnostic_underline(&self, severity: Severity) -> Option<Underline> {
        self.theme.style(diagnostic_scope(severity))?.underline()
    }

    fn diff_mark(&self, line: usize, diff: Option<LineChange>) -> Option<(Mark, Style)> {
        let diff = if self.aligned {
            diff
        } else {
            self.git_diff
                .or(self.saved_diff)
                .and_then(|diff| diff.change_at(line))
        };
        let (change, scope) = match diff? {
            LineChange::Added => (LineChange::Added, "diff.plus"),
            LineChange::Modified => (LineChange::Modified, "diff.delta"),
            LineChange::Deleted => (LineChange::Deleted, "diff.minus"),
        };
        Some((Mark::Change(change), self.themed_mark(scope)))
    }

    fn themed_mark(&self, scope: &str) -> Style {
        // A gutter marker takes the color only, not the underline of the same scope.
        self.theme
            .style(scope)
            .map(TextStyle::without_underline)
            .map_or(Style::Plain, Style::Themed)
    }
}

impl RowInput {
    fn paint(&self, visual: &VisibleRow, geometry: Geometry, gutter: &GutterOptions) -> Row {
        let mut row = Row::default();
        let line = &visual.line;
        let segment = visual.index.segment;
        if geometry.diagnostic_gutter {
            let (glyph, style) = self
                .diagnostic
                .as_ref()
                .map_or((" ", Style::Plain), |(mark, style)| {
                    (mark.glyph(gutter), *style)
                });
            row.push(glyph, 1, style);
        }
        if let Some(number) = self.number {
            row.push(
                &format!(" {number:>width$} ", width = geometry.number_width),
                geometry.number_width + 2,
                Style::Dim,
            );
        } else if geometry.number_width != 0 {
            row.spaces(geometry.number_width + 2, Style::Plain);
        }
        if geometry.diff_gutter {
            let (glyph, style) = self
                .change
                .as_ref()
                .map_or((" ", Style::Plain), |(mark, style)| {
                    (mark.glyph(gutter), *style)
                });
            row.push(glyph, 1, style);
        }
        let left = geometry.left;
        let right = left + geometry.text_width;
        let last = segment + 1 == line.segments.len();
        if geometry.markers {
            let mark = if segment != 0 {
                "↪"
            } else if left > 0 && !line.glyphs.is_empty() {
                "‹"
            } else {
                " "
            };
            row.push(mark, 1, Style::Dim);
        }
        let mut painted = 0;
        for glyph in geometry.glyphs(visual) {
            let width = (glyph.column + glyph.width)
                .min(right)
                .saturating_sub(glyph.column.max(left));
            let (start, end) = (glyph.position, glyph.position + glyph.characters);
            let text = &line.text[glyph.bytes.clone()];
            let style = self.style(start, end);
            if (text == " " || text == "\t") && self.in_selection(start, end) {
                self.paint_whitespace(&mut row, text, width, style);
            } else {
                row.glyph(text, width, style, glyph.clipped || width != glyph.width);
            }
            painted += width;
        }
        let end = line.end_column(segment);
        let end_style = if geometry.end_visible(visual) {
            self.selection_style(line.end, line.end + 1)
                .unwrap_or(Style::Plain)
        } else {
            Style::Plain
        };
        if end_style != Style::Plain && painted < geometry.text_width {
            row.spaces(1, end_style);
            painted += 1;
        }
        if geometry.markers {
            row.spaces(geometry.text_width.saturating_sub(painted), Style::Plain);
            let mark = if !last {
                "↩"
            } else if end > right {
                "›"
            } else {
                " "
            };
            row.push(
                mark,
                1,
                if end_style != Style::Plain && end == right {
                    end_style
                } else {
                    Style::Dim
                },
            );
        }
        row.spaces(geometry.width.saturating_sub(row.cells), Style::Plain);
        row
    }

    /// Whether `start..end` touches a selection. The selections are sorted and do not overlap,
    /// so the first one that ends after `start` is the only one that can reach `end`.
    fn in_selection(&self, start: usize, end: usize) -> bool {
        let index = self.selections.partition_point(|range| range.end <= start);
        self.selections
            .get(index)
            .is_some_and(|range| range.start < end)
    }

    /// Shows a space as `·` and a tab as `→`, with spaces filling the rest of its width. The
    /// mark and the filler get the cell's own selection style, so the cell looks like the
    /// other selected cells. The whitespace color is added on top of a themed style only:
    /// a reversed selection keeps its colors, because the mark's color would become the
    /// background there.
    fn paint_whitespace(&self, row: &mut Row, text: &str, width: usize, base: Style) {
        if width == 0 {
            return;
        }
        let mark = if text == "\t" { "→" } else { "·" };
        let style = match base {
            Style::Themed(text_style) => self.whitespace_style.map_or(base, |whitespace| {
                Style::Themed(text_style.overlay(whitespace))
            }),
            Style::Plain => self.whitespace_style.map_or(Style::Dim, Style::Themed),
            other => other,
        };
        row.push(mark, 1, style);
        row.spaces(width - 1, base);
    }

    fn selection_style(&self, start: usize, end: usize) -> Option<Style> {
        let search = self.matches[self
            .matches
            .partition_point(|(range, _)| range.end <= start)..]
            .iter()
            .take_while(|(range, _)| range.start < end)
            .map(|(_, style)| *style)
            .max();
        match search {
            Some(MatchStyle::Current) => Some(
                self.current_style
                    .map_or(Style::SearchCurrent, Style::Themed),
            ),
            Some(MatchStyle::Preview) => {
                Some(self.match_style.map_or(Style::SearchMatch, Style::Themed))
            }
            Some(MatchStyle::Marked) => {
                Some(self.marked_style.map_or(Style::SearchMatch, Style::Themed))
            }
            None => {
                let selection = self
                    .selections
                    .get(self.selections.partition_point(|range| range.end <= start));
                (selection.is_some_and(|range| range.start < end)
                    || self.cursors.binary_search(&start).is_ok())
                .then_some(Style::Reverse)
            }
        }
    }

    fn style(&self, start: usize, end: usize) -> Style {
        let style = self.selection_style(start, end).unwrap_or_else(|| {
            self.syntax
                .get(self.syntax.partition_point(|(range, _)| range.end <= start))
                .filter(|(range, _)| range.start < end)
                .map_or(Style::Plain, |(_, style)| Style::Themed(*style))
        });
        // The bracket style goes on top of the text style. Selections and search keep theirs.
        let style = match self.bracket_style.filter(|_| {
            self.brackets
                .iter()
                .any(|range| range.start < end && start < range.end)
        }) {
            Some(bracket) => match style {
                Style::Plain => Style::Themed(bracket),
                Style::Themed(base) => Style::Themed(base.overlay(bracket)),
                other => other,
            },
            None => style,
        };
        let underline = self
            .diagnostic_ranges
            .iter()
            .find(|(range, _)| range.start < end && start < range.end)
            .map(|(_, underline)| *underline);
        let Some(underline) = underline else {
            return style;
        };
        // An underline goes under a plain, themed, or reversed cell. Other styles keep theirs.
        let base = match style {
            Style::Plain => TextStyle::default(),
            Style::Themed(base) => base,
            Style::Reverse => TextStyle::reversed(),
            other => return other,
        };
        Style::Themed(base.underlined_by(underline))
    }
}
