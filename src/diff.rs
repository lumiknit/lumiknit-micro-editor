use crate::edit::ChangeSet;
use imara_diff::{Algorithm, Diff, InternedInput};
use ropey::Rope;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineChange {
    Added,
    Modified,
    Deleted,
}

/// What a line hunk does to the old text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiffTag {
    Equal,
    Insert,
    Delete,
    Replace,
}

/// One diff operation in line units. Owned, so line numbers can be moved after edits.
#[derive(Clone)]
pub(crate) struct Hunk {
    pub(crate) tag: DiffTag,
    pub(crate) old: Range<usize>,
    pub(crate) new: Range<usize>,
}

/// Line hunks from `old` to `new`, with the equal runs between the changes included so
/// both sides are covered. Uses imara-diff's histogram algorithm, as Helix does: it gives
/// more readable hunks than Myers.
pub(crate) fn line_hunks(old: &str, new: &str) -> Vec<Hunk> {
    let input = InternedInput::new(old, new);
    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);

    let (old_len, new_len) = (input.before.len(), input.after.len());
    let mut hunks = Vec::new();
    let (mut old_pos, mut new_pos) = (0, 0);
    for hunk in diff.hunks() {
        let old = hunk.before.start as usize..hunk.before.end as usize;
        let new = hunk.after.start as usize..hunk.after.end as usize;
        if old.start > old_pos {
            hunks.push(Hunk {
                tag: DiffTag::Equal,
                old: old_pos..old.start,
                new: new_pos..new.start,
            });
        }
        let tag = match (old.is_empty(), new.is_empty()) {
            (true, _) => DiffTag::Insert,
            (_, true) => DiffTag::Delete,
            _ => DiffTag::Replace,
        };
        (old_pos, new_pos) = (old.end, new.end);
        hunks.push(Hunk { tag, old, new });
    }
    if old_pos < old_len {
        hunks.push(Hunk {
            tag: DiffTag::Equal,
            old: old_pos..old_len,
            new: new_pos..new_len,
        });
    }
    hunks
}

pub struct LineDiff {
    hunks: Vec<Hunk>,
    lines: usize,
}

impl LineDiff {
    /// Line diff from `old` to `new`. It can be slow on large files, so it runs on the git
    /// worker thread, never on the UI thread. A missing `old` makes every line added.
    pub fn exact(old: Option<&Rope>, new: &Rope) -> Self {
        let old_text = old.map(Rope::to_string).unwrap_or_default();
        Self {
            hunks: line_hunks(&old_text, &new.to_string()),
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

    /// The first line of each change, in order. A deletion counts as the line after it, the
    /// same line its gutter mark is drawn on.
    pub fn change_starts(&self) -> impl Iterator<Item = usize> + '_ {
        let last = self.lines.saturating_sub(1);
        self.hunks
            .iter()
            .filter(|hunk| hunk.tag != DiffTag::Equal)
            .map(move |hunk| hunk.new.start.min(last))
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
mod tests;
