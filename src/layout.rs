use crate::buffer::Buffer;
use crate::diff::{Alignment, LineChange};
use crate::edit::ChangeSet;
use crate::text::LineLayout;
use serde::Deserialize;
use std::{collections::HashMap, rc::Rc};

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LineNumbers {
    #[default]
    Absolute,
    Relative,
    Off,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViewOptions {
    pub wrap: bool,
    pub line_numbers: LineNumbers,
    pub gutter: GutterOptions,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GutterOptions {
    pub diagnostics: bool,
    pub diff: bool,
    #[serde(deserialize_with = "gutter_glyph")]
    pub error: String,
    #[serde(deserialize_with = "gutter_glyph")]
    pub warning: String,
    #[serde(deserialize_with = "gutter_glyph")]
    pub info: String,
    #[serde(deserialize_with = "gutter_glyph")]
    pub hint: String,
    #[serde(deserialize_with = "gutter_glyph")]
    pub added: String,
    #[serde(deserialize_with = "gutter_glyph")]
    pub modified: String,
    #[serde(deserialize_with = "gutter_glyph")]
    pub deleted: String,
}

fn gutter_glyph<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;
    let glyph = String::deserialize(deserializer)?;
    if glyph.width() == 1
        && glyph.graphemes(true).count() == 1
        && !glyph.chars().any(char::is_control)
    {
        Ok(glyph)
    } else {
        Err(serde::de::Error::custom(
            "gutter marker must be one display cell",
        ))
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct VisualRow {
    pub line: usize,
    pub segment: usize,
}

#[derive(Clone, Default)]
pub struct View {
    top: VisualRow,
    left: usize,
    pub text_width: usize,
    /// Rows shown the last time the view was drawn. Page motions use it.
    pub text_height: usize,
    detached: bool,
    cache: LineCache,
}

impl View {
    /// The first logical line on screen.
    pub fn top_line(&self) -> usize {
        self.top.line
    }

    pub fn focus_cursor(&mut self) {
        self.detached = false;
    }

    pub fn detach_cursor(&mut self) {
        self.detached = true;
    }

    pub fn scroll(&mut self, buffer: &Buffer, down: bool, rows: usize, wrap: bool) {
        let wrap = wrap_width(wrap, self.text_width);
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

    pub fn apply_change(&mut self, change: &ChangeSet, buffer: &Buffer) {
        let before = &change.before;
        let after = buffer.text();
        if self.top.line != 0 {
            let top = before.line_to_char(self.top.line.min(before.len_lines() - 1));
            self.top.line = after.char_to_line(change.map_offset(top));
        }
        if let Some((version, wrap, tab_width)) = self.cache.key
            && version == change.before_version
        {
            self.cache.lines = std::mem::take(&mut self.cache.lines)
                .into_iter()
                .filter_map(|(line, layout)| {
                    let range = change.map_unchanged_range(
                        before.line_to_char(line)..before.line_to_char(line + 1),
                    )?;
                    let line = after.char_to_line(range.start);
                    (range == (after.line_to_char(line)..after.line_to_char(line + 1)))
                        .then_some((line, layout))
                })
                .collect();
            self.cache.key = Some((change.after_version, wrap, tab_width));
        }
    }
}

#[derive(Clone, Default)]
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
            .or_insert_with(|| {
                Rc::new(LineLayout::new(
                    buffer.text().line(line),
                    wrap,
                    buffer.tab_width(),
                ))
            })
            .clone()
    }
}

pub struct VisibleRow {
    pub index: VisualRow,
    pub line: Rc<LineLayout>,
    pub start: usize,
    pub screen_row: usize,
    pub change: Option<LineChange>,
}

pub struct Viewport {
    pub rows: Vec<VisibleRow>,
    pub number_width: usize,
    pub diagnostic_gutter: bool,
    pub diff_gutter: bool,
    pub markers: bool,
    pub text_width: usize,
    pub left: usize,
    pub cursor: Option<(usize, usize)>,
    aligned: bool,
}

struct Columns {
    number_width: usize,
    diagnostic_gutter: bool,
    diff_gutter: bool,
    markers: bool,
    text_width: usize,
    prefix: usize,
}

impl Columns {
    fn new(width: usize, digits: usize, gutter: &GutterOptions) -> Self {
        let diagnostic_gutter = width >= 4 && gutter.diagnostics;
        let diff_gutter = width >= 4 && gutter.diff;
        let gutters = usize::from(diagnostic_gutter) + usize::from(diff_gutter);
        let number_width = if digits > 0 && width >= digits + gutters + 3 {
            digits
        } else {
            0
        };
        let prefix = gutter_width(gutters, number_width);
        let markers = width >= prefix + 3;
        Self {
            number_width,
            diagnostic_gutter,
            diff_gutter,
            markers,
            text_width: width
                .saturating_sub(prefix)
                .saturating_sub(usize::from(markers) * 2),
            prefix,
        }
    }

    fn caret(&self, column: usize, left: usize, wrap: bool) -> Option<usize> {
        let offset = column.checked_sub(left)?;
        if !wrap && offset >= self.text_width {
            return None;
        }
        Some(
            self.prefix
                + usize::from(self.markers)
                + offset.min(self.text_width.saturating_sub(usize::from(!self.markers))),
        )
    }
}

/// Wrap width used by both scrolling and viewport layout. A zero-width text area never wraps.
fn wrap_width(wrap: bool, text_width: usize) -> Option<usize> {
    (wrap && text_width > 0).then_some(text_width)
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
        let digits = line_number_digits(buffer, options.line_numbers);
        let original_top = view.top;
        let columns = Columns::new(width, digits, &options.gutter);
        let Columns {
            number_width,
            diagnostic_gutter,
            diff_gutter,
            markers,
            text_width,
            ..
        } = columns;
        let wrap = wrap_width(options.wrap, text_width);
        let line = view.cache.get(buffer, current_line, wrap);
        let (segment, column) = line.locate(head - buffer.text().line_to_char(current_line));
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
            rows.push(VisibleRow {
                index,
                line,
                start: buffer.text().line_to_char(index.line),
                screen_row: rows.len(),
                change: None,
            });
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
        view.text_height = height;
        view.cache
            .lines
            .retain(|line, _| (top.line..=last).contains(line));
        let cursor = rows
            .iter()
            .position(|row| row.index == caret)
            .and_then(|row| Some((columns.caret(column, left, options.wrap)?, row)));
        Self {
            rows,
            number_width,
            diagnostic_gutter,
            diff_gutter,
            markers,
            text_width,
            left,
            cursor,
            aligned: false,
        }
    }

    pub fn build_aligned(
        buffer: &Buffer,
        view: &mut View,
        size: (usize, usize),
        options: &ViewOptions,
        head: usize,
        aligned: (&Alignment, usize, usize),
    ) -> Self {
        let (width, height) = size;
        let (alignment, top, side) = aligned;
        let current = buffer.text().char_to_line(head);
        let rows: Vec<_> = (top..(top + height).min(alignment.len))
            .enumerate()
            .filter_map(|(screen_row, row)| {
                let (line, change) = alignment.row(row, side);
                let line = line?;
                Some(VisibleRow {
                    index: VisualRow { line, segment: 0 },
                    start: buffer.text().line_to_char(line),
                    line: view.cache.get(buffer, line, None),
                    screen_row,
                    change,
                })
            })
            .collect();
        let digits = line_number_digits(buffer, options.line_numbers);
        let columns = Columns::new(width, digits, &options.gutter);
        let cursor = rows
            .iter()
            .find(|row| row.index.line == current)
            .and_then(|row| {
                let (_, column) = row.line.locate(head - row.start);
                if !view.detached {
                    view.left = view
                        .left
                        .min(column)
                        .max((column + 1).saturating_sub(columns.text_width));
                }
                Some((columns.caret(column, view.left, false)?, row.screen_row))
            });
        view.text_width = columns.text_width;
        view.cache.lines.retain(|line, _| {
            rows.first()
                .zip(rows.last())
                .is_some_and(|(first, last)| (first.index.line..=last.index.line).contains(line))
        });
        Self {
            rows,
            number_width: columns.number_width,
            diagnostic_gutter: columns.diagnostic_gutter,
            diff_gutter: columns.diff_gutter,
            markers: columns.markers,
            text_width: columns.text_width,
            left: view.left,
            cursor,
            aligned: true,
        }
    }

    pub fn position_at(&self, column: usize, row: usize) -> Option<usize> {
        let gutters = usize::from(self.diagnostic_gutter) + usize::from(self.diff_gutter);
        let prefix = gutter_width(gutters, self.number_width) + usize::from(self.markers);
        let target = column.saturating_sub(prefix).min(self.text_width);
        self.rows
            .binary_search_by_key(&row, |row| row.screen_row)
            .ok()
            .map(|index| &self.rows[index])
            .map(|row| row.start + row.line.at_column(row.index.segment, self.left + target))
            .or_else(|| {
                (!self.aligned)
                    .then(|| self.rows.last().map(|last| last.start + last.line.end))
                    .flatten()
            })
    }
}

fn gutter_width(gutters: usize, number_width: usize) -> usize {
    gutters + number_width + 2 * usize::from(number_width > 0)
}

fn line_number_digits(buffer: &Buffer, numbers: LineNumbers) -> usize {
    if numbers == LineNumbers::Off {
        0
    } else {
        buffer.text().len_lines().ilog10() as usize + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::{Direction, Edit, Selection};

    fn view_options() -> ViewOptions {
        // The shipped default hides line numbers; these tests exercise numbering.
        ViewOptions {
            line_numbers: LineNumbers::Absolute,
            ..crate::config::Config::defaults().unwrap().settings.view
        }
    }

    #[test]
    fn scrolling_leaves_the_cursor_in_place_and_focus_uses_the_margin() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text(&"abc\n".repeat(20), Edit::Command, 0);
        buffer.move_to_line(8);
        let original = buffer.selections()[0];
        let mut view = View::default();
        let options = view_options();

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
        let viewport = Viewport::build(&buffer, &mut view, 14, 5, &view_options(), 0, None);
        assert_eq!(viewport.position_at(8, 0), Some(2));
        assert_eq!(viewport.position_at(9, 0), Some(2));
        assert_eq!(viewport.position_at(6, 1), Some(6));
    }

    #[test]
    fn hiding_gutter_columns_updates_cursor_and_mouse_coordinates() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("abc", Edit::Command, 0);
        buffer.move_to_line(1);
        let mut view = View::default();
        let mut options = ViewOptions {
            line_numbers: LineNumbers::Off,
            ..view_options()
        };
        for (diagnostics, diff, text_column) in
            [(true, true, 3), (false, true, 2), (false, false, 1)]
        {
            options.gutter.diagnostics = diagnostics;
            options.gutter.diff = diff;
            let viewport = Viewport::build(&buffer, &mut view, 20, 5, &options, 0, None);
            assert_eq!(viewport.cursor, Some((text_column, 0)));
            assert_eq!(viewport.position_at(text_column + 1, 0), Some(1));
        }
    }

    #[test]
    fn changes_reuse_layout_for_unchanged_prefix_lines() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("first\nsecond", Edit::Command, 0);
        let mut view = View::default();
        let first = view.cache.get(&buffer, 0, None);
        let second = view.cache.get(&buffer, 1, None);

        let edit = buffer.type_text("!", Edit::Command, 10).unwrap();
        view.apply_change(&edit, &buffer);
        assert!(Rc::ptr_eq(&first, &view.cache.get(&buffer, 0, None)));
        assert!(!Rc::ptr_eq(&second, &view.cache.get(&buffer, 1, None)));

        let undo = buffer.history(false).unwrap();
        view.apply_change(&undo, &buffer);
        assert!(Rc::ptr_eq(&first, &view.cache.get(&buffer, 0, None)));
        assert_eq!(view.cache.get(&buffer, 1, None).text, "second");
    }

    #[test]
    fn layouts_follow_unedited_lines_when_line_and_character_offsets_shift() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("first\r\n한글\r\nthird", Edit::Command, 10);
        let mut view = View::default();
        let middle = view.cache.get(&buffer, 1, None);
        let last = view.cache.get(&buffer, 2, None);
        buffer.set_selections(vec![Selection::cursor(0)]);
        let change = buffer.type_text("extra\r\n", Edit::Command, 10).unwrap();
        view.apply_change(&change, &buffer);
        assert!(Rc::ptr_eq(&middle, &view.cache.get(&buffer, 2, None)));
        assert!(Rc::ptr_eq(&last, &view.cache.get(&buffer, 3, None)));
        buffer.move_to_line(1);
        let options = ViewOptions {
            wrap: false,
            ..view_options()
        };
        let viewport = Viewport::build(&buffer, &mut view, 30, 10, &options, 0, None);
        assert_eq!(
            viewport.position_at(8, 2),
            Some(buffer.text().line_to_char(2) + 1)
        );

        let undo = buffer.history(false).unwrap();
        view.apply_change(&undo, &buffer);
        assert!(Rc::ptr_eq(&middle, &view.cache.get(&buffer, 1, None)));
        assert!(Rc::ptr_eq(&last, &view.cache.get(&buffer, 2, None)));
    }

    #[test]
    fn wrap_keeps_wide_graphemes_together_and_moves_by_visual_row() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("abc한d\nxyz", Edit::Command, 1000);
        let line = LineLayout::new(buffer.text().line(0), Some(4), buffer.tab_width());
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
    fn line_number_width_stays_stable_and_tiny_viewports_leave_room_for_text() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text(&"x\n".repeat(120), Edit::Command, 1000);
        buffer.move_to_line(95);
        let mut view = View::default();
        let absolute =
            Viewport::build(&buffer, &mut view, 30, 10, &view_options(), 0, None);
        assert_eq!(absolute.number_width, 3);
        buffer.move_to_line(100);
        let absolute =
            Viewport::build(&buffer, &mut view, 30, 10, &view_options(), 0, None);
        assert_eq!(absolute.number_width, 3);
        assert_eq!(absolute.rows.last().unwrap().index.line, 99);

        let relative = ViewOptions {
            line_numbers: LineNumbers::Relative,
            ..view_options()
        };
        assert_eq!(
            Viewport::build(&buffer, &mut view, 30, 10, &relative, 0, None).number_width,
            3
        );
        let tiny = Viewport::build(&buffer, &mut view, 1, 0, &relative, 0, None);
        assert_eq!(tiny.text_width, 1);
        assert!(!tiny.markers);
    }
}
