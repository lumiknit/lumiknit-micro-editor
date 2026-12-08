use super::*;

impl Buffer {
    pub fn move_cursor(&mut self, direction: Direction, extend: bool, wrap: Option<usize>) {
        let vertical = matches!(direction, Direction::Up | Direction::Down);
        if vertical && (self.goal_columns.len() != self.selections.len() || self.goal_wrap != wrap)
        {
            self.goal_columns = self
                .selections
                .iter()
                .map(|selection| match wrap {
                    Some(width) => {
                        let line = self.text.char_to_line(selection.head);
                        LineLayout::new(self.text.line(line), Some(width), self.tab_width())
                            .locate(selection.head - self.text.line_to_char(line))
                            .1
                    }
                    None => self.cell_column(selection.head),
                })
                .collect();
            self.goal_wrap = wrap;
        }
        let selections: Vec<_> = self
            .selections
            .iter()
            .enumerate()
            .map(|(index, selection)| {
                let goal = vertical.then(|| self.goal_columns[index]);
                let head = match (wrap, goal) {
                    (Some(width), Some(goal)) => {
                        self.wrap_destination(selection.head, direction, goal, width)
                    }
                    _ => self.destination(selection.head, direction, goal),
                };
                Selection {
                    head,
                    anchor: if extend { selection.anchor } else { head },
                }
            })
            .collect();
        let count = selections.len();
        self.replace_selections(selections);
        self.group = None;
        if !vertical || self.selections.len() != count {
            self.goal_columns.clear();
        }
    }

    pub(super) fn wrap_destination(
        &self,
        position: usize,
        direction: Direction,
        goal: usize,
        width: usize,
    ) -> usize {
        let line = self.text.char_to_line(position);
        let layout = LineLayout::new(self.text.line(line), Some(width), self.tab_width());
        let start = self.text.line_to_char(line);
        let (segment, _) = layout.locate(position - start);
        match direction {
            Direction::Up if segment > 0 => start + layout.at_column(segment - 1, goal),
            Direction::Down if segment + 1 < layout.segments.len() => {
                start + layout.at_column(segment + 1, goal)
            }
            Direction::Up if line > 0 => {
                let previous =
                    LineLayout::new(self.text.line(line - 1), Some(width), self.tab_width());
                self.text.line_to_char(line - 1)
                    + previous.at_column(previous.segments.len() - 1, goal)
            }
            Direction::Down if line + 1 < self.text.len_lines() => {
                self.text.line_to_char(line + 1)
                    + LineLayout::new(self.text.line(line + 1), Some(width), self.tab_width())
                        .at_column(0, goal)
            }
            _ => position,
        }
    }

    pub fn add_cursor(&mut self, direction: Direction) {
        let edge = match direction {
            Direction::Up => self.selections.iter().map(|selection| selection.head).min(),
            _ => self.selections.iter().map(|selection| selection.head).max(),
        }
        .unwrap_or_default();
        let destination = self.destination(edge, direction, Some(self.cell_column(edge)));
        self.add_cursor_at(destination);
    }

    pub fn add_cursor_at(&mut self, position: usize) {
        let mut selections = self.selections.clone();
        selections.push(Selection::cursor(position));
        self.set_selections(selections);
    }

    pub fn move_to_line(&mut self, line: usize) {
        let line = line.saturating_sub(1).min(self.text.len_lines() - 1);
        self.set_selections(vec![Selection::cursor(self.text.line_to_char(line))]);
    }

    /// Moves the cursor to a 1-based line and column. The column is clamped to the line.
    pub fn move_to_position(&mut self, line: usize, column: usize) {
        let line = line.saturating_sub(1).min(self.text.len_lines() - 1);
        let content = line_content_len(self.text.line(line));
        let offset = column.saturating_sub(1).min(content);
        let position = self.text.line_to_char(line) + offset;
        self.set_selections(vec![Selection::cursor(position)]);
    }

    /// Selects whole lines `start` through `end` (1-based, inclusive). The selection runs from
    /// the start of `start` to the end of `end`, and the head is on `end`.
    pub fn select_line_range(&mut self, start: usize, end: usize) {
        let last = self.text.len_lines() - 1;
        let start = start.saturating_sub(1).min(last);
        let end = end.saturating_sub(1).min(last);
        let anchor = self.text.line_to_char(start);
        let head = self.text.line_to_char(end) + line_content_len(self.text.line(end));
        self.set_selections(vec![Selection { anchor, head }]);
    }

    pub fn cell_column(&self, position: usize) -> usize {
        let line = self.text.char_to_line(position);
        let start = self.text.line_to_char(line);
        column_at(self.text.line(line), self.tab_width(), position - start)
    }

    pub fn tab_width(&self) -> usize {
        self.editing.indent.width
    }

    pub fn indentation(&self) -> Indentation {
        self.editing.indent
    }

    /// The indentation this buffer gets from its own language options and detected indent,
    /// without any change made by the user since.
    pub fn configured_indentation(&self) -> Indentation {
        self.options
            .clone()
            .resolve(self.detected_indent, self.auto_detect_indent)
            .indent
    }

    /// The indentation found in the text when the file was loaded.
    #[cfg(test)]
    pub fn detected_indentation(&self) -> Option<DetectedIndent> {
        self.detected_indent
    }

    /// Whether the file uses CRLF line breaks.
    pub fn crlf(&self) -> bool {
        self.crlf
    }

    pub fn configure_editing(&mut self, options: EditingOptions, auto_detect_indent: bool) {
        self.editing = options
            .clone()
            .resolve(self.detected_indent, auto_detect_indent);
        self.options = options;
        self.auto_detect_indent = auto_detect_indent;
        self.goal_columns.clear();
    }

    pub(super) fn at_column(&self, line: usize, goal: usize) -> usize {
        let text = self.text.line(line);
        let content = text.slice(..line_content_len(text));
        self.text.line_to_char(line) + offset_at_column(content, self.tab_width(), goal)
    }

    pub(super) fn destination(
        &self,
        position: usize,
        direction: Direction,
        goal: Option<usize>,
    ) -> usize {
        let line = self.text.char_to_line(position);
        match direction {
            Direction::Left => self.grapheme_step(position, false),
            Direction::Right => self.grapheme_step(position, true),
            Direction::LineStart => self.text.line_to_char(line),
            Direction::LineEnd => line_content_end(&self.text, line),
            Direction::Start => 0,
            Direction::End => self.text.len_chars(),
            Direction::SmartLineStart => {
                let start = self.text.line_to_char(line);
                let content = self
                    .text
                    .line(line)
                    .slice(..line_content_len(self.text.line(line)));
                let first = start
                    + content
                        .chars()
                        .take_while(|&ch| ch == ' ' || ch == '\t')
                        .count();
                if position == first { start } else { first }
            }
            Direction::WordLeft => word_left(&self.text, position),
            Direction::WordRight => word_right(&self.text, position),
            Direction::SubwordLeft => subword_left(&self.text, position),
            Direction::SubwordRight => subword_right(&self.text, position),
            Direction::Up if line > 0 => self.at_column(line - 1, goal.unwrap_or_default()),
            Direction::Down if line + 1 < self.text.len_lines() => {
                self.at_column(line + 1, goal.unwrap_or_default())
            }
            Direction::Up | Direction::Down => position,
        }
    }

    /// Moves one grapheme. Line terminators are graphemes too, so this crosses line breaks.
    pub(super) fn grapheme_step(&self, position: usize, forward: bool) -> usize {
        let text = self.text.slice(..);
        if forward {
            next_grapheme_boundary(text, position)
        } else {
            prev_grapheme_boundary(text, position)
        }
    }

    /// Moves every cursor by `lines` rows, for page motions. Extending keeps the anchors.
    pub fn move_pages(&mut self, down: bool, lines: usize, extend: bool, wrap: Option<usize>) {
        let direction = if down { Direction::Down } else { Direction::Up };
        for _ in 0..lines.max(1) {
            self.move_cursor(direction, extend, wrap);
        }
    }
}
