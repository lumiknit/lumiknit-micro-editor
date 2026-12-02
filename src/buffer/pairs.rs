use super::*;

impl Buffer {
    pub(super) fn pair_edit(&self, ch: char, selection: Selection) -> Option<PlannedEdit> {
        let pairs = self.editing.pairs.pairs();
        let range = selection.range();
        let next = self.text.get_char(range.end);
        if range.is_empty() {
            if pairs.contains(&(ch, ch)) && self.escaped_at(range.start) {
                return None;
            }
            if next == Some(ch) && pairs.iter().any(|&(_, close)| close == ch) {
                return Some(PlannedEdit::delete(range).select(Selection::cursor(1)));
            }
        }
        let &(_, close) = pairs.iter().find(|&&(open, _)| open == ch)?;
        if range.is_empty() {
            if next.is_some_and(|next| {
                !next.is_whitespace()
                    && !")]}>,.;:".contains(next)
                    && !pairs.iter().any(|&(_, close)| close == next)
            }) {
                return None;
            }
            return Some(
                PlannedEdit::insert(range, &format!("{ch}{close}")).select(Selection::cursor(1)),
            );
        }

        let mut text = Rope::from(self.text.slice(range.clone()));
        text.insert_char(0, ch);
        text.insert_char(text.len_chars(), close);
        let inserted = text.len_chars();
        let preserved = Selection {
            anchor: selection.anchor - range.start + 1,
            head: selection.head - range.start + 1,
        };
        Some(
            PlannedEdit::replace(range, Replacement::from(text.slice(..)), inserted)
                .select(preserved),
        )
    }

    pub(super) fn escaped_at(&self, position: usize) -> bool {
        let mut chars = self.text.chars_at(position);
        let mut escaped = false;
        while chars.prev() == Some('\\') {
            escaped = !escaped;
        }
        escaped
    }

    /// Wraps each selection in `open` and `close`. A cursor wraps the word under it, or
    /// gets the pair around it when no word is there. Each selection then covers the text
    /// it wrapped, and the edit is one undo step.
    pub fn surround(&mut self, open: char, close: char, undo_limit: usize) -> Option<ChangeSet> {
        let ranges: Vec<Range<usize>> = self
            .selections
            .iter()
            .map(|selection| {
                let range = selection.range();
                if range.is_empty() {
                    word_range(&self.text, range.start)
                } else {
                    range
                }
            })
            .collect();
        let mut order: Vec<usize> = (0..ranges.len()).collect();
        order.sort_by_key(|&index| ranges[index].start);
        let (open, close) = (open.to_string(), close.to_string());
        let mut edits = Vec::with_capacity(order.len() * 2);
        let mut selections = self.selections.clone();
        // Each earlier wrap adds one opener and one closer before this range.
        let mut shift = 0;
        for index in order {
            let range = ranges[index].clone();
            edits.push((None, PlannedEdit::insert(range.start..range.start, &open)));
            edits.push((None, PlannedEdit::insert(range.end..range.end, &close)));
            let (start, end) = (range.start + shift + 1, range.end + shift + 1);
            let selection = self.selections[index];
            selections[index] = if selection.anchor <= selection.head {
                Selection {
                    anchor: start,
                    head: end,
                }
            } else {
                Selection {
                    anchor: end,
                    head: start,
                }
            };
            shift += 2;
        }
        self.apply_plans(Edit::Command, undo_limit, edits, selections)
    }

    /// The delimiter pairs of kind `delimiter` that surround each cursor, without repeats.
    /// Each pair is the offsets of its opening and closing delimiter.
    pub fn enclosing_pairs(&self, delimiter: char) -> Vec<(usize, usize)> {
        let mut pairs: Vec<_> = self
            .selections
            .iter()
            .filter_map(|selection| {
                crate::textobject::surrounding(&self.text, selection.head, delimiter)
            })
            .collect();
        pairs.sort_unstable();
        pairs.dedup();
        pairs
    }

    /// Replaces the delimiters of each pair with `delimiters`, or removes them when `None`.
    /// Selections keep their text. Pairs must be sorted and must not share a delimiter.
    pub fn rewrite_pairs(
        &mut self,
        pairs: &[(usize, usize)],
        delimiters: Option<(char, char)>,
        undo_limit: usize,
    ) -> Option<ChangeSet> {
        let (open, close) = delimiters.map_or((String::new(), String::new()), |(open, close)| {
            (open.to_string(), close.to_string())
        });
        let mut edits = Vec::with_capacity(pairs.len() * 2);
        for &(start, end) in pairs {
            edits.push((start..start + 1, open.clone()));
            edits.push((end..end + 1, close.clone()));
        }
        edits.sort_by_key(|(range, _)| range.start);
        self.apply_format_edits(edits, undo_limit)
    }
}
