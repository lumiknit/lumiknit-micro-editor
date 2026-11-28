use crate::textutil::{first_cell_past, graphemes, line_content_len};
use ropey::RopeSlice;
use std::ops::Range;

// Re-exported so the UI modules keep their `crate::text::{cell_width, display_width}` paths.
pub use crate::textutil::{cell_width, display_width};

pub struct Glyph {
    pub bytes: Range<usize>,
    pub position: usize,
    pub characters: usize,
    pub column: usize,
    pub width: usize,
    pub clipped: bool,
}

pub struct LineLayout {
    pub text: String,
    pub glyphs: Vec<Glyph>,
    pub segments: Vec<Range<usize>>,
    pub end: usize,
}

impl LineLayout {
    pub fn new(source: RopeSlice<'_>, wrap: Option<usize>, tab_width: usize) -> Self {
        let content = source.slice(..line_content_len(source));
        let text = content.to_string();
        let mut glyphs = Vec::new();
        let mut segments = Vec::new();
        let mut first = 0;
        let mut column = 0;
        for grapheme in graphemes(content) {
            let glyph: &str = &grapheme.text;
            // Tab stops follow the visual column within the current segment.
            let mut cells = cell_width(glyph, column, tab_width);
            let mut width = wrap.map_or(cells, |limit| cells.min(limit));
            if wrap.is_some_and(|limit| column + width > limit) {
                segments.push(first..glyphs.len());
                first = glyphs.len();
                column = 0;
                cells = cell_width(glyph, column, tab_width);
                width = wrap.map_or(cells, |limit| cells.min(limit));
            }
            glyphs.push(Glyph {
                bytes: grapheme.byte..grapheme.byte + glyph.len(),
                position: grapheme.start,
                characters: grapheme.chars,
                column,
                width,
                clipped: width != cells,
            });
            column += width;
        }
        segments.push(first..glyphs.len());
        Self {
            text,
            glyphs,
            segments,
            end: content.len_chars(),
        }
    }

    pub fn locate(&self, position: usize) -> (usize, usize) {
        let index = self
            .glyphs
            .partition_point(|glyph| glyph.position < position);
        let segment = self
            .segments
            .partition_point(|range| range.end <= index)
            .min(self.segments.len() - 1);
        let column = self
            .glyphs
            .get(index)
            .map_or_else(|| self.end_column(segment), |glyph| glyph.column);
        (segment, column)
    }

    pub fn end_column(&self, segment: usize) -> usize {
        self.glyphs[self.segments[segment].clone()]
            .last()
            .map_or(0, |glyph| glyph.column + glyph.width)
    }

    /// Char offset of the cell at `column` within `segment`, using the same rule as
    /// `textutil::offset_at_column`. Past the end of a wrapped row this is the row's last
    /// cell; past the end of the last row it is the end of the line.
    pub fn at_column(&self, segment: usize, column: usize) -> usize {
        let glyphs = &self.glyphs[self.segments[segment].clone()];
        let spans = glyphs
            .iter()
            .map(|glyph| (glyph.position, glyph.column, glyph.width));
        if let Some(position) = first_cell_past(spans, column) {
            position
        } else if segment + 1 < self.segments.len() {
            glyphs.last().map_or(self.end, |glyph| glyph.position)
        } else {
            self.end
        }
    }
}
