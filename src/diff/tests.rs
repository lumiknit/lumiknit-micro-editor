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
