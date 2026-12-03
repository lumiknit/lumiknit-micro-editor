use super::*;

impl Buffer {
    /// The lines the selections touch, in order. A selection ending at the start of a line
    /// does not touch that line.
    pub(super) fn selected_lines(&self) -> BTreeSet<usize> {
        let mut lines = BTreeSet::new();
        for selection in &self.selections {
            let range = selection.range();
            let first = self.text.char_to_line(range.start);
            let last = self
                .text
                .char_to_line(range.end - usize::from(!range.is_empty()));
            lines.extend(first..=last);
        }
        lines
    }

    pub fn indent_lines(&mut self, unindent: bool, undo_limit: usize) -> Option<ChangeSet> {
        let lines = self.selected_lines();
        let unit = (!unindent).then(|| self.editing.indent.unit());
        let inserted = unit.as_ref().map_or(0, |unit| unit.chars().count());
        let indent = unit.map(|unit| Replacement::with_len(&unit, inserted));
        let width = self.tab_width();
        let mut plans = Vec::new();
        let mut positions = Vec::new();
        let mut offset = 0isize;
        for line in lines {
            let start = self.text.line_to_char(line);
            let plan = if let Some(indent) = &indent {
                PlannedEdit::replace(start..start, indent.clone(), inserted)
            } else {
                let line = self.text.line(line);
                let spaces = line.chars().take(width).take_while(|&ch| ch == ' ').count();
                let tab = spaces < width && line.get_char(spaces) == Some('\t');
                let removed = spaces + usize::from(tab);
                if removed == 0 {
                    continue;
                }
                PlannedEdit::delete(start..start + removed)
            };
            offset += plan.inserted as isize - plan.range.len() as isize;
            positions.push((plan.range.clone(), offset));
            plans.push((None, plan));
        }
        let map = |position: usize, cursor: bool| {
            let index = positions.partition_point(|(range, _)| {
                range.start < position || (cursor && range.start == position)
            });
            if index == 0 {
                position
            } else {
                let (range, offset) = &positions[index - 1];
                position.max(range.end).saturating_add_signed(*offset)
            }
        };
        let selections = self
            .selections
            .iter()
            .map(|selection| {
                // A selection ending at the start of a line keeps excluding that line.
                let cursor = selection.anchor == selection.head;
                Selection {
                    anchor: map(selection.anchor, cursor),
                    head: map(selection.head, cursor),
                }
            })
            .collect();
        self.apply_plans(Edit::Command, undo_limit, plans, selections)
    }

    /// Sets the indent used for new indentation. The text does not change.
    pub fn set_indentation(&mut self, indent: Indentation) {
        self.editing.indent = indent;
        self.goal_columns.clear();
    }

    /// Rewrites the leading whitespace of every line from the current indent to `to`, and
    /// makes `to` the indent of the buffer. Only leading whitespace changes, and the edit is
    /// one undo step. A line keeps its visual depth in whole levels of the current width,
    /// and any remainder stays as spaces.
    pub fn reindent(&mut self, to: Indentation, undo_limit: usize) -> Option<ChangeSet> {
        let from = self.editing.indent;
        let mut edits = Vec::new();
        for line in 0..self.text.len_lines() {
            let text = self.text.line(line);
            let leading = text
                .chars()
                .take_while(|&ch| ch == ' ' || ch == '\t')
                .count();
            if leading == 0 {
                continue;
            }
            let old = text.slice(..leading).to_string();
            let width = display_width(&old, from.width);
            let replacement = reindent_leading(width, from.width, to);
            if replacement != old {
                let start = self.text.line_to_char(line);
                edits.push((start..start + leading, replacement));
            }
        }
        let change = self.apply_format_edits(edits, undo_limit);
        self.set_indentation(to);
        change
    }
}

/// Leading whitespace for a visual `width` in the indent `to`. Whole levels of `from_width`
/// become indent units of `to`, and the remainder is spaces.
pub(super) fn reindent_leading(width: usize, from_width: usize, to: Indentation) -> String {
    let from_width = from_width.max(1);
    let level = width / from_width;
    let remainder = width % from_width;
    if to.tabs {
        format!("{}{}", "\t".repeat(level), " ".repeat(remainder))
    } else {
        " ".repeat(level * to.width + remainder)
    }
}

pub(super) fn detect_indent(text: &Rope) -> Option<DetectedIndent> {
    let mut tab_lines = 0usize;
    let mut space_lines = 0usize;
    let mut transitions = [0usize; 9];
    let mut multiples = [0usize; 9];
    let mut exact = [0usize; 9];
    let mut previous: usize = 0;

    for line in text.lines().take(500) {
        let mut chars = line.chars().peekable();
        if chars.peek() == Some(&'\t') {
            if chars.any(|ch| !ch.is_whitespace()) {
                tab_lines += 1;
                previous = 0;
            }
            continue;
        }
        let mut spaces: usize = 0;
        while chars.next_if_eq(&' ').is_some() {
            spaces += 1;
        }
        if chars.peek() == Some(&'\t') || !chars.any(|ch| !ch.is_whitespace()) {
            continue;
        }
        if spaces >= 2 {
            space_lines += 1;
            for width in 2..=8 {
                if spaces % width == 0 {
                    multiples[width] += 1;
                }
            }
            if spaces <= 8 {
                exact[spaces] += 1;
            }
        }
        let difference = previous.abs_diff(spaces);
        if (2..=8).contains(&difference) && spaces % difference == 0 {
            transitions[difference] += 1;
        }
        previous = spaces;
    }

    if tab_lines > space_lines {
        return Some(DetectedIndent::Tabs);
    }

    (2..=8)
        .filter(|&width| transitions[width] > 0 || exact[width] > 0)
        .max_by_key(|&width| {
            (
                transitions[width] * 2 + multiples[width],
                exact[width],
                std::cmp::Reverse(width),
            )
        })
        .map(DetectedIndent::Spaces)
}
