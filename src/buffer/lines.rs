use super::*;

impl Buffer {
    /// Selects whole lines, including each line break. A cursor selects its line. A
    /// selection that already covers whole lines grows by one line.
    pub fn select_lines(&mut self) {
        let len_lines = self.text.len_lines();
        let selections: Vec<Selection> = self
            .selections
            .iter()
            .copied()
            .map(|selection| {
                let range = selection.range();
                let (first, last_excl) = if range.is_empty() {
                    let line = self.text.char_to_line(range.start);
                    (line, line + 1)
                } else {
                    let first = self.text.char_to_line(range.start);
                    let end_line = self.text.char_to_line(range.end);
                    let whole = range.start == self.text.line_to_char(first)
                        && range.end == self.text.line_to_char(end_line);
                    let last_excl = if whole {
                        end_line + 1
                    } else if range.end == self.text.line_to_char(end_line) {
                        end_line
                    } else {
                        end_line + 1
                    };
                    (first, last_excl.max(first + 1))
                };
                Selection {
                    anchor: self.text.line_to_char(first),
                    head: self.text.line_to_char(last_excl.min(len_lines)),
                }
            })
            .collect();
        self.set_selections(selections);
    }

    /// Joins lines. Without a selection, joins the cursor line with the line below, or with
    /// the line above when `above`. A selection that spans lines joins all of them.
    pub fn join_lines(&mut self, above: bool, undo_limit: usize) -> Option<ChangeSet> {
        let len_lines = self.text.len_lines();
        let mut edits: Vec<(Option<usize>, PlannedEdit)> = Vec::new();
        for (index, selection) in self.selections.iter().copied().enumerate() {
            let range = selection.range();
            let first = self.text.char_to_line(range.start);
            let last = self.text.char_to_line(range.end);
            let (start, end) = if !range.is_empty() && last > first {
                (first, last)
            } else if above {
                (first.saturating_sub(1), first)
            } else {
                (first, first + 1)
            };
            let joins: Vec<usize> = if start < end && end < len_lines {
                (start..end).collect()
            } else {
                Vec::new()
            };
            if joins.is_empty() {
                // Nothing to join. The edit is empty, and it keeps this selection in place.
                edits.push((
                    Some(index),
                    PlannedEdit::delete(selection.head..selection.head),
                ));
                continue;
            }
            let count = joins.len();
            for (position, line) in joins.into_iter().enumerate() {
                let owner = (position + 1 == count).then_some(index);
                edits.push((owner, self.join_plan(line)));
            }
        }
        let selections = self.selections.clone();
        self.apply_plans(Edit::Command, undo_limit, edits, selections)
    }

    /// Copies the lines that each selection touches, placing the copy below the block, or
    /// above it with `above`. The selections stay on the original text, as one undo step.
    pub fn copy_lines(&mut self, above: bool, undo_limit: usize) -> Option<ChangeSet> {
        let text = &self.text;
        let len_lines = text.len_lines();
        let mut edits: Vec<(Option<usize>, PlannedEdit)> = Vec::new();
        for selection in self.selections.iter().copied() {
            let range = selection.range();
            let first = text.char_to_line(range.start);
            let mut last = text.char_to_line(range.end - usize::from(!range.is_empty()));
            if last > first && range.end == text.line_to_char(last) {
                last -= 1;
            }
            let start = text.line_to_char(first);
            let end = text.line_to_char((last + 1).min(len_lines));
            let block = text.slice(start..end).to_string();
            let ends_with_newline = block.ends_with('\n');
            let edit = if above {
                let block = if ends_with_newline {
                    block
                } else {
                    format!("{block}\n")
                };
                PlannedEdit::insert(start..start, &block)
            } else {
                let block = if ends_with_newline {
                    block
                } else {
                    format!("\n{block}")
                };
                PlannedEdit::insert(end..end, &block)
            };
            edits.push((None, edit));
        }
        if edits.is_empty() {
            return None;
        }
        let selections = self.selections.clone();
        self.apply_plans(Edit::Command, undo_limit, edits, selections)
    }

    /// The edit that joins `line` with the line below it. Trailing blanks of `line` and
    /// leading blanks of the next line go. A single space is put between them, unless one
    /// side is empty.
    pub(super) fn join_plan(&self, line: usize) -> PlannedEdit {
        let text = &self.text;
        let line_start = text.line_to_char(line);
        let mut tail = line_content_end(text, line);
        while tail > line_start && matches!(text.char(tail - 1), ' ' | '\t') {
            tail -= 1;
        }
        let next_end = line_content_end(text, line + 1);
        let mut head = text.line_to_char(line + 1);
        while head < next_end && matches!(text.char(head), ' ' | '\t') {
            head += 1;
        }
        if tail == line_start || head == next_end {
            PlannedEdit::delete(tail..head)
        } else {
            PlannedEdit::insert(tail..head, " ")
        }
    }

    /// Moves every line that a selection touches one row up or down, as one undo step.
    /// Line ends stay in their rows, so CRLF and a missing final newline keep their
    /// places. Selections move with their text. Returns `None` when a touched line is
    /// already at the edge of the file.
    pub fn move_lines(&mut self, down: bool, undo_limit: usize) -> Option<ChangeSet> {
        let text = &self.text;
        let phantom = text.len_chars() > 0 && text.char(text.len_chars() - 1) == '\n';
        let content_lines = text.len_lines() - usize::from(phantom);
        // The phantom line after a final line break is not a row that can move.
        let touched: BTreeSet<usize> = self
            .selected_lines()
            .into_iter()
            .filter(|&line| line < content_lines)
            .collect();
        let (Some(&first), Some(&last)) = (touched.first(), touched.last()) else {
            return None;
        };
        if (down && last + 1 >= content_lines) || (!down && first == 0) {
            return None;
        }
        // Runs of consecutive touched lines. Each run swaps with the line beside it.
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for &line in &touched {
            match runs.last_mut() {
                Some((_, end)) if *end + 1 == line => *end = line,
                _ => runs.push((line, line)),
            }
        }
        let lo = if down { first } else { first - 1 };
        let hi = if down { last + 1 } else { last };
        // `order[k]` is the old line that ends up at row `lo + k`.
        let mut order: Vec<usize> = (lo..=hi).collect();
        if down {
            // Bottom runs first, so the lines above them keep their rows.
            for &(start, end) in runs.iter().rev() {
                let neighbor = order.remove(end + 1 - lo);
                order.insert(start - lo, neighbor);
            }
        } else {
            for &(start, end) in &runs {
                let neighbor = order.remove(start - 1 - lo);
                order.insert(end - lo, neighbor);
            }
        }
        let mut newline = vec![0; hi + 1 - lo];
        for (row, &old) in order.iter().enumerate() {
            newline[old - lo] = row + lo;
        }
        let bodies: Vec<(String, String)> = (lo..=hi)
            .map(|line| {
                let line = text.line(line);
                let content = line_content_len(line);
                (
                    line.slice(..content).to_string(),
                    line.slice(content..).to_string(),
                )
            })
            .collect();
        // Start of each row in the new text, relative to the span start.
        let span_start = text.line_to_char(lo);
        let span_end = text.line_to_char(hi + 1);
        let mut row_starts = Vec::with_capacity(order.len());
        let mut new_text = String::new();
        let mut position = span_start;
        for (row, &old) in order.iter().enumerate() {
            // Line ends keep their row, so only the body moves.
            let body = &bodies[old - lo].0;
            let eol = &bodies[row].1;
            row_starts.push(position);
            new_text.push_str(body);
            new_text.push_str(eol);
            position += body.chars().count() + eol.chars().count();
        }
        let map = |offset: usize| {
            let line = text.char_to_line(offset);
            let column = offset - text.line_to_char(line);
            if line < lo || line > hi {
                return offset;
            }
            let after_run = down
                && column == 0
                && line > lo
                && touched.contains(&(line - 1))
                && !touched.contains(&line);
            if after_run {
                // A selection ending at the start of the line below the moved run ends after it.
                let row = newline[line - 1 - lo] + 1;
                return if row > hi {
                    span_end
                } else {
                    row_starts[row - lo]
                };
            }
            row_starts[newline[line - lo] - lo] + column
        };
        let selections = self
            .selections
            .iter()
            .map(|selection| Selection {
                anchor: map(selection.anchor),
                head: map(selection.head),
            })
            .collect();
        let inserted = new_text.chars().count();
        let edit = PlannedEdit::replace(
            span_start..span_end,
            Replacement::with_len(&new_text, inserted),
            inserted,
        );
        self.apply_plans(Edit::Command, undo_limit, vec![(None, edit)], selections)
    }
}
