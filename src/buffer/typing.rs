use super::*;

impl Buffer {
    pub fn type_text(&mut self, text: &str, kind: Edit, undo_limit: usize) -> Option<ChangeSet> {
        let normalized = self.normalize_newlines(text);
        let inserted = normalized.chars().count();
        let replacement = Replacement::with_len(&normalized, inserted);
        self.edit(kind, undo_limit, |_, selection| {
            PlannedEdit::replace(selection.range(), replacement.clone(), inserted)
        })
    }

    /// The line terminator this buffer writes for new line breaks.
    pub(super) fn eol(&self) -> &'static str {
        if self.crlf { "\r\n" } else { "\n" }
    }

    pub(crate) fn normalize_newlines(&self, text: &str) -> String {
        with_line_breaks(text, self.eol())
    }

    pub fn type_character(&mut self, ch: char, undo_limit: usize) -> Option<ChangeSet> {
        let replacement = Replacement::with_len(ch.encode_utf8(&mut [0; 4]), 1);
        self.edit(Edit::Typing, undo_limit, |buffer, selection| {
            buffer
                .pair_edit(ch, selection)
                .unwrap_or_else(|| PlannedEdit::replace(selection.range(), replacement.clone(), 1))
        })
    }

    pub fn enter(
        &mut self,
        undo_limit: usize,
        is_code: impl Fn(&Rope, usize) -> bool,
    ) -> Option<ChangeSet> {
        let newline = self.eol();
        self.edit(Edit::Command, undo_limit, |buffer, selection| {
            let range = selection.range();
            if !buffer.editing.auto_indent {
                return PlannedEdit::insert(range, newline);
            }
            let line = buffer.text.char_to_line(range.start);
            let start = buffer.text.line_to_char(line);
            let indent: String = buffer
                .text
                .slice(start..range.start)
                .chars()
                .take_while(|&char| is_indent(char))
                .collect();
            let mut text = format!("{newline}{indent}");
            let mut previous = buffer.text.chars_at(range.start);
            let mut position = range.start;
            while position > start {
                position -= 1;
                let Some(ch) = previous.prev() else {
                    break;
                };
                if is_indent(ch) {
                    continue;
                }
                if let Some(close) = textobject::closer_of(ch)
                    && is_code(&buffer.text, position)
                {
                    text.push_str(&buffer.editing.indent.unit());
                    if buffer.text.get_char(range.end) == Some(close) {
                        let inner = text.chars().count();
                        text.push_str(newline);
                        text.push_str(&indent);
                        return PlannedEdit::insert(range, &text).select(Selection::cursor(inner));
                    }
                }
                break;
            }
            PlannedEdit::insert(range, &text)
        })
    }

    pub fn tab(&mut self, undo_limit: usize) -> Option<ChangeSet> {
        self.edit(Edit::Command, undo_limit, |buffer, selection| {
            let range = selection.range();
            if buffer.editing.indent.tabs {
                PlannedEdit::insert(range, "\t")
            } else {
                let width = buffer.tab_width();
                let spaces = width - buffer.cell_column(range.start) % width;
                PlannedEdit::insert(range, &" ".repeat(spaces))
            }
        })
    }

    pub fn delete(&mut self, backward: bool, undo_limit: usize) -> Option<ChangeSet> {
        let kind = if backward {
            Edit::Backspace
        } else {
            Edit::Command
        };
        self.edit(kind, undo_limit, |buffer, selection| {
            let range = selection.range();
            if !range.is_empty() {
                return PlannedEdit::delete(range);
            }
            let head = selection.head;
            let range = if backward {
                if let Some(target) = buffer.indent_backspace_target(head) {
                    target..head
                } else if let (Some(left), Some(right)) = (
                    head.checked_sub(1)
                        .and_then(|position| buffer.text.get_char(position)),
                    buffer.text.get_char(head),
                ) && buffer.editing.pairs.pairs().contains(&(left, right))
                    && (left != right || !buffer.escaped_at(head - 1))
                {
                    head - 1..head + 1
                } else {
                    buffer.grapheme_step(head, false)..head
                }
            } else {
                head..buffer.grapheme_step(head, true)
            };
            PlannedEdit::delete(range)
        })
    }

    /// For a backspace in the leading spaces of a line with space indentation, the position
    /// one indent level back: columns 1..=width go to 0, width+1..=2*width go to width, and
    /// so on. `None` when the cursor is not inside leading spaces or indents with tabs.
    fn indent_backspace_target(&self, head: usize) -> Option<usize> {
        if self.editing.indent.tabs {
            return None;
        }
        let width = self.tab_width();
        let line_start = self.text.line_to_char(self.text.char_to_line(head));
        let column = head - line_start;
        if width == 0 || column == 0 {
            return None;
        }
        if !self
            .text
            .slice(line_start..head)
            .chars()
            .all(|ch| ch == ' ')
        {
            return None;
        }
        Some(line_start + (column - 1) / width * width)
    }

    /// Deletes from each cursor to where `direction` would move it. Selections are deleted
    /// as they are. A cursor that cannot move deletes one character in that direction.
    pub fn delete_to(&mut self, direction: Direction, undo_limit: usize) -> Option<ChangeSet> {
        let forward = matches!(
            direction,
            Direction::Right
                | Direction::WordRight
                | Direction::SubwordRight
                | Direction::LineEnd
                | Direction::End
        );
        self.edit(Edit::Command, undo_limit, |buffer, selection| {
            let range = selection.range();
            if !range.is_empty() {
                return PlannedEdit::delete(range);
            }
            let head = selection.head;
            let mut target = buffer.destination(head, direction, None);
            if target == head {
                target = buffer.grapheme_step(head, forward);
            }
            PlannedEdit::delete(head.min(target)..head.max(target))
        })
    }
}
