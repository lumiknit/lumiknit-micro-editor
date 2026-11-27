use crate::buffer::{Buffer, cell_width};
use crate::edit::ChangeSet;
use serde::Deserialize;
use std::{collections::HashMap, ops::Range, rc::Rc};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LineNumbers {
    #[default]
    Absolute,
    Relative,
    Off,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ViewOptions {
    pub wrap: bool,
    pub line_numbers: LineNumbers,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            wrap: true,
            line_numbers: LineNumbers::Absolute,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct VisualRow {
    pub line: usize,
    pub segment: usize,
}

#[derive(Default)]
pub struct View {
    top: VisualRow,
    left: usize,
    pub text_width: usize,
    detached: bool,
    cache: LineCache,
}

impl View {
    pub fn focus_cursor(&mut self) {
        self.detached = false;
    }

    pub fn detach_cursor(&mut self) {
        self.detached = true;
    }

    pub fn scroll(&mut self, buffer: &Buffer, down: bool, rows: usize, wrap: bool) {
        let wrap = (wrap && self.text_width != 0).then_some(self.text_width);
        self.top = self.shift_rows(buffer, self.top, down, rows, wrap, None);
        self.detach_cursor();
    }

    fn shift_rows(
        &mut self,
        buffer: &Buffer,
        mut row: VisualRow,
        down: bool,
        rows: usize,
        wrap: Option<usize>,
        stop: Option<VisualRow>,
    ) -> VisualRow {
        for _ in 0..rows {
            if stop.is_some_and(|stop| row <= stop) {
                break;
            }
            if down {
                let count = self.cache.get(buffer, row.line, wrap).segments.len();
                if row.segment + 1 < count {
                    row.segment += 1;
                } else if row.line + 1 < buffer.text().len_lines() {
                    row = VisualRow {
                        line: row.line + 1,
                        segment: 0,
                    };
                } else {
                    break;
                }
            } else if row.segment > 0 {
                row.segment -= 1;
            } else if row.line > 0 {
                row.line -= 1;
                row.segment = self.cache.get(buffer, row.line, wrap).segments.len() - 1;
            } else {
                break;
            }
        }
        row
    }

    pub fn apply_change(&mut self, change: &ChangeSet) {
        if let Some((version, wrap, tab_width)) = self.cache.key
            && version == change.before_version
        {
            let first_changed = change.unchanged_prefix_lines();
            self.cache.lines.retain(|&line, _| line < first_changed);
            self.cache.key = Some((change.after_version, wrap, tab_width));
        }
    }
}

#[derive(Default)]
struct LineCache {
    key: Option<(usize, Option<usize>, usize)>,
    lines: HashMap<usize, Rc<LineLayout>>,
}

impl LineCache {
    fn get(&mut self, buffer: &Buffer, line: usize, wrap: Option<usize>) -> Rc<LineLayout> {
        let key = (buffer.version(), wrap, buffer.tab_width());
        if self.key != Some(key) {
            self.lines.clear();
            self.key = Some(key);
        }
        self.lines
            .entry(line)
            .or_insert_with(|| Rc::new(LineLayout::new(buffer, line, wrap)))
            .clone()
    }
}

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
    pub fn new(buffer: &Buffer, line: usize, wrap: Option<usize>) -> Self {
        let mut text = buffer.text().line(line).to_string();
        if text.ends_with('\n') {
            text.pop();
            if text.ends_with('\r') {
                text.pop();
            }
        }
        let mut glyphs = Vec::new();
        let mut segments = Vec::new();
        let mut first = 0;
        let mut position = buffer.text().line_to_char(line);
        let mut logical_column = 0;
        let mut column = 0;
        for (byte, glyph) in text.grapheme_indices(true) {
            let cells = cell_width(glyph, logical_column, buffer.tab_width());
            let width = wrap.map_or(cells, |limit| cells.min(limit));
            if wrap.is_some_and(|limit| column + width > limit) {
                segments.push(first..glyphs.len());
                first = glyphs.len();
                column = 0;
            }
            let characters = glyph.chars().count();
            glyphs.push(Glyph {
                bytes: byte..byte + glyph.len(),
                position,
                characters,
                column,
                width,
                clipped: width != cells,
            });
            position += characters;
            column += width;
            logical_column += cells;
        }
        segments.push(first..glyphs.len());
        Self {
            text,
            glyphs,
            segments,
            end: position,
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

    pub fn at_column(&self, segment: usize, column: usize) -> usize {
        let glyphs = &self.glyphs[self.segments[segment].clone()];
        let index = glyphs.partition_point(|glyph| glyph.column + glyph.width <= column);
        if let Some(glyph) = glyphs.get(index) {
            glyph.position
        } else if segment + 1 < self.segments.len() {
            glyphs.last().map_or(self.end, |glyph| glyph.position)
        } else {
            self.end
        }
    }
}

pub struct VisibleRow {
    pub index: VisualRow,
    pub line: Rc<LineLayout>,
}

pub struct Viewport {
    pub rows: Vec<VisibleRow>,
    pub number_width: usize,
    pub gutter: bool,
    pub markers: bool,
    pub text_width: usize,
    pub left: usize,
    pub cursor: Option<(usize, usize)>,
}

impl Viewport {
    pub fn build(
        buffer: &Buffer,
        view: &mut View,
        width: usize,
        height: usize,
        options: &ViewOptions,
        cursor_in: usize,
        focus: Option<usize>,
    ) -> Self {
        let head = focus.unwrap_or(buffer.selections()[0].head);
        let current_line = buffer.text().char_to_line(head);
        let mut digits = match options.line_numbers {
            LineNumbers::Absolute => decimal_width(if view.detached {
                view.top.line + 1
            } else {
                current_line + 1
            }),
            LineNumbers::Relative => 1,
            LineNumbers::Off => 0,
        };
        let original_top = view.top;
        loop {
            let gutter = width >= 4;
            let number_width = if digits > 0 && width >= digits + 5 {
                digits
            } else {
                0
            };
            let prefix = usize::from(gutter) + number_width + usize::from(number_width > 0);
            let markers = width >= prefix + 3;
            let text_width = width - prefix - usize::from(markers) * 2;
            let wrap = options.wrap.then_some(text_width);
            let line = view.cache.get(buffer, current_line, wrap);
            let (segment, column) = line.locate(head);
            let caret = VisualRow {
                line: current_line,
                segment,
            };
            let mut top = original_top;
            top.line = top.line.min(buffer.text().len_lines() - 1);
            let top_line = view.cache.get(buffer, top.line, wrap);
            top.segment = top.segment.min(top_line.segments.len() - 1);
            if !view.detached {
                let last = height.saturating_sub(1);
                let margin = cursor_in.min(last / 2);
                let maximum = view.shift_rows(buffer, caret, false, margin, wrap, None);
                top = top.min(maximum);
                let minimum = view.shift_rows(buffer, caret, false, last - margin, wrap, Some(top));
                top = top.max(minimum);
            }
            let mut rows = Vec::with_capacity(height);
            let mut index = top;
            while rows.len() < height && index.line < buffer.text().len_lines() {
                let line = view.cache.get(buffer, index.line, wrap);
                let count = line.segments.len();
                rows.push(VisibleRow { index, line });
                if index.segment + 1 == count {
                    index = VisualRow {
                        line: index.line + 1,
                        segment: 0,
                    };
                } else {
                    index.segment += 1;
                }
            }
            let last = rows.last().map_or(top.line, |row| row.index.line);
            let visible_digits = match options.line_numbers {
                LineNumbers::Absolute => decimal_width(last + 1),
                LineNumbers::Relative => decimal_width(
                    top.line
                        .abs_diff(current_line)
                        .max(last.abs_diff(current_line)),
                ),
                LineNumbers::Off => 0,
            };
            if number_width > 0 && visible_digits > digits {
                digits = visible_digits;
                continue;
            }

            let left = if options.wrap {
                0
            } else if view.detached {
                view.left
            } else {
                view.left
                    .min(column)
                    .max((column + 1).saturating_sub(text_width))
            };
            view.top = top;
            view.left = left;
            view.text_width = text_width;
            view.cache
                .lines
                .retain(|line, _| (top.line..=last).contains(line));
            let cursor = rows
                .iter()
                .position(|row| row.index == caret)
                .and_then(|row| {
                    let offset = column.checked_sub(left)?;
                    if !options.wrap && offset >= text_width {
                        return None;
                    }
                    let col = offset.min(text_width - usize::from(!markers));
                    Some((prefix + usize::from(markers) + col, row))
                });
            return Self {
                rows,
                number_width,
                gutter,
                markers,
                text_width,
                left,
                cursor,
            };
        }
    }

    pub fn position_at(&self, column: usize, row: usize) -> Option<usize> {
        let prefix = usize::from(self.gutter)
            + self.number_width
            + usize::from(self.number_width > 0)
            + usize::from(self.markers);
        let target = column.saturating_sub(prefix).min(self.text_width);
        self.rows
            .get(row)
            .map(|row| row.line.at_column(row.index.segment, self.left + target))
            .or_else(|| self.rows.last().map(|last| last.line.end))
    }
}

fn decimal_width(number: usize) -> usize {
    number.checked_ilog10().unwrap_or(0) as usize + 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::{Direction, Edit, Selection};

    #[test]
    fn scrolling_leaves_the_cursor_in_place_and_focus_uses_the_margin() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text(&"abc\n".repeat(20), Edit::Command, 0);
        buffer.move_to_line(8);
        let original = buffer.selections()[0];
        let mut view = View::default();
        let options = ViewOptions::default();

        let focused = Viewport::build(&buffer, &mut view, 40, 5, &options, 1, None);
        assert_eq!(focused.cursor.unwrap().1, 3);
        view.scroll(&buffer, true, 6, options.wrap);
        let detached = Viewport::build(&buffer, &mut view, 40, 5, &options, 1, None);
        assert!(detached.cursor.is_none());
        assert_eq!(buffer.selections()[0], original);

        view.focus_cursor();
        let focused = Viewport::build(&buffer, &mut view, 40, 5, &options, 1, None);
        assert_eq!(focused.cursor.unwrap().1, 1);
    }

    #[test]
    fn mouse_coordinates_map_through_gutter_wrap_and_wide_graphemes() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("ab한cdefghij", Edit::Command, 0);
        buffer.move_to_line(1);
        let mut view = View::default();
        let viewport = Viewport::build(&buffer, &mut view, 12, 5, &ViewOptions::default(), 0, None);
        assert_eq!(viewport.position_at(6, 0), Some(2));
        assert_eq!(viewport.position_at(7, 0), Some(2));
        assert_eq!(viewport.position_at(4, 1), Some(6));
    }

    #[test]
    fn changes_reuse_layout_for_unchanged_prefix_lines() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("first\nsecond", Edit::Command, 0);
        let mut view = View::default();
        let first = view.cache.get(&buffer, 0, None);
        let second = view.cache.get(&buffer, 1, None);

        let edit = buffer.type_text("!", Edit::Command, 10).unwrap();
        view.apply_change(&edit);
        assert!(Rc::ptr_eq(&first, &view.cache.get(&buffer, 0, None)));
        assert!(!Rc::ptr_eq(&second, &view.cache.get(&buffer, 1, None)));

        let undo = buffer.history(false).unwrap();
        view.apply_change(&undo);
        assert!(Rc::ptr_eq(&first, &view.cache.get(&buffer, 0, None)));
        assert_eq!(view.cache.get(&buffer, 1, None).text, "second");
    }

    #[test]
    fn wrap_keeps_wide_graphemes_together_and_moves_by_visual_row() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("abc한d\nxyz", Edit::Command, 1000);
        let line = LineLayout::new(&buffer, 0, Some(4));
        assert_eq!(line.segments, [0..3, 3..5]);
        assert_eq!(line.locate(3), (1, 0));
        assert_eq!(line.locate(4), (1, 2));
        assert_eq!(line.locate(5), (1, 3));

        buffer.set_selections(vec![Selection::cursor(2)]);
        buffer.move_cursor(Direction::Down, true, Some(4));
        assert_eq!(buffer.selections(), [Selection { anchor: 2, head: 4 }]);
        buffer.move_cursor(Direction::Down, false, Some(4));
        assert_eq!(buffer.selections(), [Selection::cursor(8)]);
    }

    #[test]
    fn line_numbers_follow_visible_rows_and_tiny_viewports_leave_room_for_text() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text(&"x\n".repeat(120), Edit::Command, 1000);
        buffer.move_to_line(95);
        let mut view = View::default();
        let absolute =
            Viewport::build(&buffer, &mut view, 30, 10, &ViewOptions::default(), 0, None);
        assert_eq!(absolute.number_width, 2);
        buffer.move_to_line(100);
        let absolute =
            Viewport::build(&buffer, &mut view, 30, 10, &ViewOptions::default(), 0, None);
        assert_eq!(absolute.number_width, 3);
        assert_eq!(absolute.rows.last().unwrap().index.line, 99);

        let relative = ViewOptions {
            line_numbers: LineNumbers::Relative,
            ..ViewOptions::default()
        };
        assert_eq!(
            Viewport::build(&buffer, &mut view, 30, 10, &relative, 0, None).number_width,
            1
        );
        let tiny = Viewport::build(&buffer, &mut view, 1, 0, &relative, 0, None);
        assert_eq!(tiny.text_width, 1);
        assert!(!tiny.markers);
    }
}
