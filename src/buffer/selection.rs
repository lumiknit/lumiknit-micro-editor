use super::*;

impl Buffer {
    pub fn has_selection(&self) -> bool {
        self.selections
            .iter()
            .any(|selection| selection.anchor != selection.head)
    }

    pub fn selections(&self) -> &[Selection] {
        &self.selections
    }

    pub fn selected_text(&self) -> Option<String> {
        let ranges = Selection::ranges(self.selections());
        (!ranges.is_empty()).then(|| {
            ranges
                .into_iter()
                .map(|range| self.text.slice(range).to_string())
                .collect::<Vec<_>>()
                .join(self.eol())
        })
    }

    /// The text of each non-empty selection in position order, when there are several.
    pub fn selected_pieces(&self) -> Option<Vec<String>> {
        let ranges = Selection::ranges(&self.selections);
        (ranges.len() > 1).then(|| {
            ranges
                .into_iter()
                .map(|range| self.text.slice(range).to_string())
                .collect()
        })
    }

    /// Replaces each selection with its own piece. The pieces go to the selections in position
    /// order, and a cursor receives its piece as an insertion. One undo step. `pieces` must
    /// have one entry per selection.
    pub fn insert_pieces(&mut self, pieces: &[String], undo_limit: usize) -> Option<ChangeSet> {
        let mut order: Vec<usize> = (0..self.selections.len()).collect();
        order.sort_by_key(|&index| self.selections[index].range().start);
        let edits: Vec<(Option<usize>, PlannedEdit)> = order
            .into_iter()
            .zip(pieces)
            .map(|(index, piece)| {
                let text = self.normalize_newlines(piece);
                (
                    Some(index),
                    PlannedEdit::insert(self.selections[index].range(), &text),
                )
            })
            .collect();
        self.apply_plans(Edit::Command, undo_limit, edits, self.selections.clone())
    }

    /// The full text of the line under each cursor, in position order. Cursors on the same
    /// line each get their own copy. Each piece keeps its line break.
    pub fn cursor_line_pieces(&self) -> Vec<String> {
        let mut heads: Vec<usize> = self.selections.iter().map(|s| s.head).collect();
        heads.sort_unstable();
        heads
            .into_iter()
            .map(|head| {
                let line = self.text.char_to_line(head);
                self.text.line(line).to_string()
            })
            .collect()
    }

    /// Inserts each piece as whole lines below the line of the cursor it goes with. The
    /// cursors stay where they were. A cursor on the last line gets a new line break first.
    /// `pieces` must have one entry per selection, in position order. One undo step.
    pub fn insert_line_pieces(
        &mut self,
        pieces: &[String],
        undo_limit: usize,
    ) -> Option<ChangeSet> {
        let mut order: Vec<usize> = (0..self.selections.len()).collect();
        order.sort_by_key(|&index| self.selections[index].head);
        let eol = self.eol();
        let len = self.text.len_chars();
        let ends_with_break = len > 0 && self.text.char(len - 1) == '\n';
        let mut targets: Vec<(usize, usize, String)> = Vec::new();
        for (index, piece) in order.into_iter().zip(pieces) {
            let line = self.text.char_to_line(self.selections[index].head);
            let piece = self.normalize_newlines(piece);
            let (target, text) = if line + 1 < self.text.len_lines() {
                let text = if piece.ends_with(eol) {
                    piece
                } else {
                    format!("{piece}{eol}")
                };
                (self.text.line_to_char(line + 1), text)
            } else if ends_with_break {
                (len, piece)
            } else {
                (len, format!("{eol}{piece}"))
            };
            targets.push((index, target, text));
        }
        // A cursor moves by the text inserted at or before it.
        let mut selections = self.selections.clone();
        for selection in selections.iter_mut() {
            let shift: usize = targets
                .iter()
                .filter(|(_, target, _)| *target <= selection.head)
                .map(|(_, _, text)| text.chars().count())
                .sum();
            selection.anchor += shift;
            selection.head += shift;
        }
        let edits: Vec<(Option<usize>, PlannedEdit)> = targets
            .iter()
            .map(|(_, target, text)| (None, PlannedEdit::insert(*target..*target, text)))
            .collect();
        self.apply_plans(Edit::Command, undo_limit, edits, selections)
    }

    pub fn clipboard_text(&self) -> Option<String> {
        if self.has_selection() {
            return self.selected_text();
        }
        let mut lines: Vec<_> = self
            .selections
            .iter()
            .map(|selection| self.text.char_to_line(selection.head))
            .collect();
        lines.sort_unstable();
        lines.dedup();
        let mut text = String::new();
        for line in lines {
            for chunk in self.text.line(line).chunks() {
                text.push_str(chunk);
            }
        }
        (!text.is_empty()).then_some(text)
    }

    pub fn break_group(&mut self) {
        self.group = None;
    }

    pub fn set_selections(&mut self, selections: Vec<Selection>) {
        self.replace_selections(selections);
        self.group = None;
        self.goal_columns.clear();
    }

    pub(super) fn replace_selections(&mut self, selections: Vec<Selection>) {
        self.selections = merge_selections(selections);
    }

    /// Adds a selection at the next occurrence of the selected text, searching forward and
    /// then from the top. With no selection, the word under the cursor is selected first.
    /// Returns false when there is nothing to select or no other occurrence.
    pub fn select_next_occurrence(&mut self) -> bool {
        let Some(&last) = self.selections.last() else {
            return false;
        };
        let range = last.range();
        if range.is_empty() {
            let word = word_range(&self.text, last.head);
            if word.is_empty() {
                return false;
            }
            self.set_selections(vec![Selection {
                anchor: word.start,
                head: word.end,
            }]);
            return true;
        }
        let text = &self.text;
        let needle = text.slice(range.clone());
        let len = text.len_chars();
        // Forward from the selection, then from the top of the text.
        let found = occurrence_starts(text, needle, range.end, len)
            .chain(occurrence_starts(text, needle, 0, range.end))
            .find(|&start| {
                !self
                    .selections
                    .iter()
                    .any(|selection| selection.range() == (start..start + range.len()))
            });
        let Some(start) = found else {
            return false;
        };
        let mut selections = self.selections.clone();
        selections.push(Selection {
            anchor: start,
            head: start + range.len(),
        });
        self.set_selections(selections);
        true
    }

    /// Selects every occurrence of the last selection's text, or of the word under the cursor
    /// when nothing is selected. Returns false when there is nothing to select.
    pub fn select_all_occurrences(&mut self) -> bool {
        let Some(&last) = self.selections.last() else {
            return false;
        };
        let range = if last.range().is_empty() {
            word_range(&self.text, last.head)
        } else {
            last.range()
        };
        if range.is_empty() {
            return false;
        }
        let text = &self.text;
        let needle = text.slice(range.clone());
        let selections: Vec<Selection> = occurrence_starts(text, needle, 0, text.len_chars())
            .map(|start| Selection {
                anchor: start,
                head: start + range.len(),
            })
            .collect();
        self.set_selections(selections);
        true
    }

    pub fn cut_selection(&mut self, undo_limit: usize) -> Option<ChangeSet> {
        let selected = self.has_selection();
        self.edit(Edit::Command, undo_limit, |buffer, selection| {
            if selected {
                return PlannedEdit::delete(selection.range());
            }
            let text = buffer.text();
            let line = text.char_to_line(selection.head);
            let mut start = text.line_to_char(line);
            let end = text.line_to_char(line + 1);
            if line + 1 == text.len_lines() && start > 0 {
                // The final line has no terminator of its own (or is the empty line after a
                // trailing newline), so remove the preceding line break to make it disappear.
                start -= 1;
                if splits_crlf(text, start) {
                    start -= 1;
                }
            }
            PlannedEdit::delete(start..end)
        })
    }
}

/// Starts of the occurrences of `needle` that lie inside `from..to`, in order. Like a string
/// search, an occurrence that starts inside an earlier one is skipped.
pub(super) fn occurrence_starts<'a>(
    text: &'a Rope,
    needle: RopeSlice<'a>,
    from: usize,
    to: usize,
) -> impl Iterator<Item = usize> + 'a {
    let len = needle.len_chars();
    let mut next = from;
    std::iter::from_fn(move || {
        while next + len <= to {
            let start = next;
            if text.slice(start..start + len) == needle {
                next += len;
                return Some(start);
            }
            next += 1;
        }
        None
    })
}

pub(super) fn merge_selections(selections: Vec<Selection>) -> Vec<Selection> {
    let mut ordered: Vec<_> = selections.into_iter().enumerate().collect();
    ordered.sort_by_key(|(_, selection)| (selection.range().start, selection.range().end));
    let mut merged: Vec<(usize, Selection)> = Vec::new();
    for (index, selection) in ordered {
        let right = selection.range();
        if let Some((previous_index, previous)) = merged.last_mut() {
            let left = previous.range();
            if right.start < left.end
                || (right.start == left.end && (left.is_empty() || right.is_empty()))
            {
                let end = left.end.max(right.end);
                let direction = if index < *previous_index {
                    selection
                } else {
                    *previous
                };
                *previous_index = (*previous_index).min(index);
                *previous = if direction.anchor <= direction.head {
                    Selection {
                        anchor: left.start,
                        head: end,
                    }
                } else {
                    Selection {
                        anchor: end,
                        head: left.start,
                    }
                };
                continue;
            }
        }
        merged.push((index, selection));
    }
    merged.sort_by_key(|(index, _)| *index);
    merged.into_iter().map(|(_, selection)| selection).collect()
}
