use crate::{text::cell_width, theme::TextStyle};
use crossterm::{
    QueueableCommand,
    cursor::MoveTo,
    style::{Attribute, Print, SetAttribute},
};
use std::{
    io::{self, Write},
    ops::Range,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Style {
    #[default]
    Plain,
    Dim,
    Reverse,
    InactiveStatus,
    SearchMatch,
    SearchCurrent,
    Themed(TextStyle),
}

impl From<TextStyle> for Style {
    fn from(style: TextStyle) -> Self {
        Style::Themed(style)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Span {
    style: Style,
    text: String,
    cells: usize,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Row {
    spans: Vec<Span>,
    pub cells: usize,
}

impl Row {
    /// The text of the row without styles, for tests.
    #[cfg(test)]
    pub fn plain_text(&self) -> String {
        self.spans.iter().map(|span| span.text.as_str()).collect()
    }

    /// Each span's text with its style, for tests.
    #[cfg(test)]
    pub fn styled_spans(&self) -> Vec<(String, Style)> {
        self.spans
            .iter()
            .map(|span| (span.text.clone(), span.style))
            .collect()
    }

    pub fn with_scroll_thumb(&self) -> Self {
        let mut row = self.clone();
        let Some(last) = row.spans.last_mut() else {
            return row;
        };
        let Some((offset, glyph)) = last.text.grapheme_indices(true).next_back() else {
            return row;
        };
        let width = glyph.width().min(last.cells).max(1);
        let style = last.style;
        last.text.truncate(offset);
        last.cells = last.cells.saturating_sub(width);
        row.cells = row.cells.saturating_sub(width);
        if last.cells == 0 {
            row.spans.pop();
        }
        row.spaces(width.saturating_sub(1), style);
        row.spaces(
            1,
            if style == Style::Reverse {
                Style::Plain
            } else {
                Style::Reverse
            },
        );
        row
    }

    pub fn fill_aligned(
        &mut self,
        left: &str,
        right: Option<&str>,
        width: usize,
        style: Style,
    ) -> usize {
        if let Some(right) = right.filter(|right| !right.is_empty()) {
            let cells = right.width();
            if left.is_empty() && cells > width {
                return self.fill(right, width, style);
            }
            let gap = if left.is_empty() { 0 } else { 2 };
            if cells + gap < width || (left.is_empty() && cells <= width) {
                let written = self.fill(left, width.saturating_sub(cells + gap), style);
                self.spaces(gap, style);
                self.fill(right, cells, style);
                return written;
            }
        }
        self.fill(left, width, style)
    }

    pub fn push(&mut self, text: &str, cells: usize, style: Style) {
        if cells == 0 {
            return;
        }
        if let Some(span) = self.spans.last_mut().filter(|span| span.style == style) {
            span.text.push_str(text);
            span.cells += cells;
        } else {
            self.spans.push(Span {
                text: text.into(),
                style,
                cells,
            });
        }
        self.cells += cells;
    }

    pub fn spaces(&mut self, cells: usize, style: Style) {
        self.push(&" ".repeat(cells), cells, style);
    }

    pub fn fill(&mut self, text: &str, width: usize, style: Style) -> usize {
        let mut column = 0;
        for glyph in text.graphemes(true) {
            let cells = cell_width(glyph, column, 4);
            if column + cells > width {
                break;
            }
            self.glyph(glyph, cells, style, false);
            column += cells;
        }
        self.spaces(width.saturating_sub(column), style);
        column
    }

    pub fn glyph(&mut self, glyph: &str, cells: usize, style: Style, clipped: bool) {
        if glyph == "\t" || clipped {
            self.spaces(cells, style);
        } else if glyph.chars().any(char::is_control) {
            self.push("�", cells, style);
        } else if glyph.width() == 0 {
            self.push("◌", cells, style);
        } else {
            self.push(glyph, cells, style);
        }
    }

    fn glyphs(&self) -> impl DoubleEndedIterator<Item = (&str, Style)> {
        self.spans
            .iter()
            .flat_map(|span| span.text.graphemes(true).map(|glyph| (glyph, span.style)))
    }

    pub fn damage(&self, previous: &Row) -> Range<usize> {
        let prefix = self
            .glyphs()
            .zip(previous.glyphs())
            .take_while(|(left, right)| left == right)
            .map(|((glyph, _), _)| glyph.width())
            .sum::<usize>();
        let suffix = self
            .glyphs()
            .rev()
            .zip(previous.glyphs().rev())
            .take_while(|(left, right)| left == right)
            .map(|((glyph, _), _)| glyph.width())
            .sum::<usize>();
        prefix..self.cells.saturating_sub(suffix).max(prefix)
    }

    pub fn write(
        &self,
        out: &mut impl Write,
        x: u16,
        y: u16,
        damage: Range<usize>,
    ) -> io::Result<Range<usize>> {
        if damage.is_empty() {
            return Ok(damage);
        }
        let mut column = 0;
        let mut written: Option<Range<usize>> = None;
        for span in &self.spans {
            let start = column;
            column += span.cells;
            if damage.start >= column {
                continue;
            }
            if damage.end <= start {
                break;
            }
            let (leading, trailing, text) = if damage.start <= start && column <= damage.end {
                (start, column, span.text.as_str())
            } else {
                let mut col = start;
                let mut begin = None;
                let mut last = 0;
                for (index, glyph) in span.text.grapheme_indices(true) {
                    let next = col + glyph.width();
                    if next > damage.start && col < damage.end {
                        begin.get_or_insert((col, index));
                        last = index + glyph.len();
                    }
                    if col >= damage.end {
                        break;
                    }
                    col = next;
                }
                let Some((leading, first)) = begin else {
                    continue;
                };
                (leading, col, &span.text[first..last])
            };
            if let Some(written) = &mut written {
                written.end = trailing;
            } else {
                out.queue(MoveTo(x + leading as u16, y))?;
                written = Some(leading..trailing);
            }
            match span.style {
                Style::Plain => {
                    out.queue(SetAttribute(Attribute::Reset))?;
                }
                Style::Dim => {
                    out.queue(SetAttribute(Attribute::Reset))?
                        .queue(SetAttribute(Attribute::Dim))?;
                }
                Style::Reverse | Style::InactiveStatus => {
                    out.queue(SetAttribute(Attribute::Reset))?
                        .queue(SetAttribute(Attribute::Reverse))?;
                    if span.style == Style::InactiveStatus {
                        out.queue(SetAttribute(Attribute::Dim))?;
                    }
                }
                Style::SearchMatch | Style::SearchCurrent => {
                    out.queue(SetAttribute(Attribute::Reset))?
                        .queue(SetAttribute(Attribute::Underlined))?;
                    if span.style == Style::SearchCurrent {
                        out.queue(SetAttribute(Attribute::Reverse))?;
                    }
                }
                Style::Themed(style) => style.write(out)?,
            }
            out.queue(Print(text))?;
        }
        if written.is_some() {
            out.queue(SetAttribute(Attribute::Reset))?;
        }
        Ok(written.unwrap_or_default())
    }
}
