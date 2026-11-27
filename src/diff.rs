use ropey::Rope;
use similar::{Algorithm, DiffOp, DiffTag, capture_diff_slices_deadline};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineChange {
    Added,
    Modified,
    Deleted,
}

pub struct LineDiff {
    // Keep both sides of each hunk so a future diff view can align their rows.
    hunks: Vec<DiffOp>,
    lines: usize,
}

impl LineDiff {
    pub fn between(old: Option<&Rope>, new: &Rope) -> Self {
        let old_lines: Vec<_> = old
            .into_iter()
            .flat_map(Rope::lines)
            .filter(|line| line.len_chars() > 0)
            .collect();
        let new_lines: Vec<_> = new.lines().filter(|line| line.len_chars() > 0).collect();
        let mut hunks = capture_diff_slices_deadline(
            Algorithm::Myers,
            &old_lines,
            &new_lines,
            Some(Instant::now() + Duration::from_millis(16)),
        );
        hunks.retain(|hunk| hunk.tag() != DiffTag::Equal);
        Self {
            hunks,
            lines: new.len_lines(),
        }
    }

    pub fn change_at(&self, line: usize) -> Option<LineChange> {
        let next = self.hunks.partition_point(|hunk| {
            let range = hunk.new_range();
            if range.is_empty() {
                range.start.min(self.lines - 1) < line
            } else {
                range.end <= line
            }
        });
        self.hunks.get(next).and_then(|hunk| {
            let range = hunk.new_range();
            match hunk.tag() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_disjoint_changes_including_deletion_at_eof() {
        let before = Rope::from_str("one\nremove\ntwo\nthree\nfour\nfive\nlast");
        let after = Rope::from_str("one\ntwo\nchanged\nfour\ninsert\nfive\n");
        let diff = LineDiff::between(Some(&before), &after);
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
        let diff = LineDiff::between(Some(&before), &after);
        assert_eq!(diff.change_at(1), Some(LineChange::Deleted));
    }
}
