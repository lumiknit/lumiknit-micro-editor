use crate::edit::ChangeSet;
use ropey::Rope;
use similar::{Algorithm, DiffOp, DiffTag, capture_diff_slices};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineChange {
    Added,
    Modified,
    Deleted,
}

/// One diff operation in line units. Owned, so line numbers can be moved after edits.
#[derive(Clone)]
struct Hunk {
    tag: DiffTag,
    old: Range<usize>,
    new: Range<usize>,
}

impl From<DiffOp> for Hunk {
    fn from(op: DiffOp) -> Self {
        Self {
            tag: op.tag(),
            old: op.old_range(),
            new: op.new_range(),
        }
    }
}

pub struct LineDiff {
    hunks: Vec<Hunk>,
    lines: usize,
}

impl LineDiff {
    /// Line diff from `old` to `new`. It can be slow on large files, so it runs on the git
    /// worker thread, never on the UI thread. A missing `old` makes every line added.
    pub fn exact(old: Option<&Rope>, new: &Rope) -> Self {
        let old_lines: Vec<_> = old
            .into_iter()
            .flat_map(Rope::lines)
            .filter(|line| line.len_chars() > 0)
            .collect();
        let new_lines: Vec<_> = new.lines().filter(|line| line.len_chars() > 0).collect();
        let hunks = capture_diff_slices(Algorithm::Myers, &old_lines, &new_lines);
        Self {
            hunks: hunks.into_iter().map(Hunk::from).collect(),
            lines: new.len_lines(),
        }
    }

    /// Moves the new-side line ranges through `change`, so the markers stay on the same text
    /// until a fresh diff replaces this one. `after` is the text after the change. The result
    /// is an approximation: the diff was computed for an earlier version of the text.
    pub fn remap(&mut self, change: &ChangeSet, after: &Rope) {
        let before = &change.before;
        let map = |line: usize, end: bool| {
            let at_eof = line >= before.len_lines();
            let offset = change.map_offset(before.line_to_char(line.min(before.len_lines())));
            if end && at_eof {
                after.len_lines()
            } else {
                after.char_to_line(offset.min(after.len_chars()))
            }
        };
        for hunk in &mut self.hunks {
            let start = map(hunk.new.start, false);
            hunk.new = start..map(hunk.new.end, true).max(start);
            // Lines of the old text that the change removed from the new text now show as
            // deletions. Keeping them keeps the alignment of the old side right.
            if hunk.new.is_empty() && !hunk.old.is_empty() {
                hunk.tag = DiffTag::Delete;
            }
        }
        // An insertion that the change removed entirely marks nothing. An empty range left
        // in place would hide the marker of the hunk after it.
        self.hunks
            .retain(|hunk| !(hunk.new.is_empty() && hunk.old.is_empty()));
        self.lines = after.len_lines();
    }

    pub fn change_at(&self, line: usize) -> Option<LineChange> {
        let mut next = self.hunks.partition_point(|hunk| {
            let range = &hunk.new;
            if range.is_empty() {
                range.start.min(self.lines - 1) < line
            } else {
                range.end <= line
            }
        });
        // A deletion point at this line yields to a changed range that starts on the same line.
        if self.hunks.get(next).is_some_and(|hunk| hunk.new.is_empty())
            && self
                .hunks
                .get(next + 1)
                .is_some_and(|hunk| hunk.tag != DiffTag::Equal && hunk.new.contains(&line))
        {
            next += 1;
        }
        self.hunks.get(next).and_then(|hunk| {
            let range = &hunk.new;
            match hunk.tag {
                DiffTag::Insert if range.contains(&line) => Some(LineChange::Added),
                DiffTag::Replace if range.contains(&line) => Some(LineChange::Modified),
                DiffTag::Delete if range.start.min(self.lines - 1) == line => {
                    Some(LineChange::Deleted)
                }
                _ => None,
            }
        })
    }
}

pub struct Alignment {
    runs: Vec<AlignedRun>,
    pub len: usize,
}

struct AlignedRun {
    start: usize,
    lines: [Range<usize>; 2],
    changed: bool,
}

impl Alignment {
    pub fn unchanged(lines: usize) -> Self {
        Self {
            runs: vec![AlignedRun {
                start: 0,
                lines: [0..lines, 0..lines],
                changed: false,
            }],
            len: lines,
        }
    }

    pub fn new(old: &Rope, new: &Rope, diff: &LineDiff) -> Self {
        let mut len = 0;
        let tails = diff
            .hunks
            .last()
            .map_or([0, 0], |hunk| [hunk.old.end, hunk.new.end]);
        // Rope has an empty terminal line after a newline (and for an empty file).
        let tail = [tails[0]..old.len_lines(), tails[1]..new.len_lines()];
        let runs = diff
            .hunks
            .iter()
            .map(|hunk| {
                (
                    [hunk.old.clone(), hunk.new.clone()],
                    hunk.tag != DiffTag::Equal,
                )
            })
            .chain(std::iter::once((tail, false)))
            .filter(|(lines, _)| lines.iter().any(|range| !range.is_empty()))
            .map(|(lines, changed)| {
                let start = len;
                len += lines[0].len().max(lines[1].len());
                AlignedRun {
                    start,
                    lines,
                    changed,
                }
            })
            .collect();
        Self { runs, len }
    }

    pub fn row(&self, row: usize, side: usize) -> (Option<usize>, Option<LineChange>) {
        let i = self.runs.partition_point(|run| run.start <= row) - 1;
        let run = &self.runs[i];
        let offset = row - run.start;
        let range = &run.lines[side];
        if offset >= range.len() {
            return (None, None);
        }
        let change = run.changed.then(|| {
            if offset < run.lines[1 - side].len() {
                LineChange::Modified
            } else if side == 0 {
                LineChange::Deleted
            } else {
                LineChange::Added
            }
        });
        (Some(range.start + offset), change)
    }

    pub fn row_for_line(&self, line: usize, side: usize) -> usize {
        let i = self.runs.partition_point(|run| run.lines[side].end <= line);
        let run = &self.runs[i];
        run.start + (line - run.lines[side].start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Replacement, TextEdit};
    use std::sync::Arc;

    #[test]
    fn remapped_markers_follow_inserted_lines() {
        let old = Rope::from_str("a\nb\n");
        let new = Rope::from_str("a\nc\nb\n");
        let mut diff = LineDiff::exact(Some(&old), &new);
        assert_eq!(diff.change_at(1), Some(LineChange::Added));
        // Insert "x\n" before everything; the added "c" line moves down to line 2.
        let after = Rope::from_str("x\na\nc\nb\n");
        let change = ChangeSet {
            before_version: 0,
            after_version: 1,
            before: new,
            batches: vec![Arc::from(vec![TextEdit::with_len(
                0..0,
                Replacement::from("x\n"),
                2,
            )])],
        };
        diff.remap(&change, &after);
        assert_eq!(diff.change_at(1), None);
        assert_eq!(diff.change_at(2), Some(LineChange::Added));
    }

    #[test]
    fn remapped_markers_follow_deleted_lines() {
        let old = Rope::from_str("a\nb\nc\n");
        let new = Rope::from_str("a\nX\nc\n");
        let mut diff = LineDiff::exact(Some(&old), &new);
        assert_eq!(diff.change_at(1), Some(LineChange::Modified));
        // Delete the first line "a\n", so the modified "X" line moves up to line 0.
        let after = Rope::from_str("X\nc\n");
        let change = ChangeSet {
            before_version: 0,
            after_version: 1,
            before: new,
            batches: vec![Arc::from(vec![TextEdit::with_len(
                0..2,
                Replacement::from(""),
                0,
            )])],
        };
        diff.remap(&change, &after);
        assert_eq!(diff.change_at(0), Some(LineChange::Modified));
        assert_eq!(diff.change_at(1), None);
    }

    #[test]
    fn projects_disjoint_changes_including_deletion_at_eof() {
        let before = Rope::from_str("one\nremove\ntwo\nthree\nfour\nfive\nlast");
        let after = Rope::from_str("one\ntwo\nchanged\nfour\ninsert\nfive\n");
        let diff = LineDiff::exact(Some(&before), &after);
        let changes: Vec<_> = (0..after.len_lines())
            .map(|line| diff.change_at(line))
            .collect();
        assert_eq!(
            changes,
            [
                None,
                Some(LineChange::Deleted),
                Some(LineChange::Modified),
                None,
                Some(LineChange::Added),
                None,
                Some(LineChange::Deleted),
            ]
        );

        let before = Rope::from_str("one\ntwo\n");
        let after = Rope::from_str("one\n");
        let diff = LineDiff::exact(Some(&before), &after);
        assert_eq!(diff.change_at(1), Some(LineChange::Deleted));
    }

    #[test]
    fn alignment_places_insertions_and_deletions_opposite_empty_rows() {
        let old = Rope::from_str("start\nold\nkept\nremove\nend\n");
        let new = Rope::from_str("start\nnew\ninsert\nkept\nend\n");
        let alignment = Alignment::new(&old, &new, &LineDiff::exact(Some(&old), &new));
        use LineChange::*;
        let actual: Vec<_> = (0..alignment.len)
            .map(|row| [alignment.row(row, 0), alignment.row(row, 1)])
            .collect();
        assert_eq!(
            actual,
            [
                [(Some(0), None), (Some(0), None)],
                [(Some(1), Some(Modified)), (Some(1), Some(Modified))],
                [(None, None), (Some(2), Some(Added))],
                [(Some(2), None), (Some(3), None)],
                [(Some(3), Some(Deleted)), (None, None)],
                [(Some(4), None), (Some(4), None)],
                [(Some(5), None), (Some(5), None)],
            ]
        );
        for (side, lines) in [old.len_lines(), new.len_lines()].into_iter().enumerate() {
            for line in 0..lines {
                assert_eq!(
                    alignment.row(alignment.row_for_line(line, side), side).0,
                    Some(line)
                );
            }
        }
    }
}
