use super::*;

fn replay(change: &ChangeSet) -> Rope {
    let mut text = change.before.clone();
    for batch in &change.batches {
        apply_batch(&mut text, batch);
    }
    text
}

#[test]
fn adopt_disk_text_is_one_clean_undoable_edit_that_keeps_cursors() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let path = file.path().to_owned();
    std::fs::write(&path, "alpha\nbeta\ngamma\n").unwrap();
    let mut buffer = Buffer::new(Some(path.clone())).unwrap();
    buffer.set_selections(vec![Selection::cursor(2)]);

    std::fs::write(&path, "alpha\nbeta\ngamma\nomega\n").unwrap();
    assert_eq!(buffer.disk_state(), DiskState::Changed);
    let fresh = Buffer::new(Some(path)).unwrap();
    let change = buffer.adopt_disk_text(fresh, 10).unwrap();

    assert_eq!(buffer.text().to_string(), "alpha\nbeta\ngamma\nomega\n");
    assert_eq!(change.batches.len(), 1);
    assert_eq!(buffer.selections(), [Selection::cursor(2)]);
    assert!(!buffer.dirty());
    assert_eq!(buffer.disk_state(), DiskState::Unchanged);

    // Undo goes back to the old text, which no longer matches the file, so it is dirty.
    buffer.history(false).unwrap();
    assert_eq!(buffer.text().to_string(), "alpha\nbeta\ngamma\n");
    assert!(buffer.dirty());
    buffer.history(true).unwrap();
    assert_eq!(buffer.text().to_string(), "alpha\nbeta\ngamma\nomega\n");
    assert!(!buffer.dirty());
}

#[test]
fn adopt_disk_text_replaces_only_the_changed_middle() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let path = file.path().to_owned();
    std::fs::write(&path, "alpha\nbeta\ngamma\n").unwrap();
    let mut buffer = Buffer::new(Some(path.clone())).unwrap();
    buffer.set_selections(vec![Selection::cursor(1), Selection::cursor(15)]);

    std::fs::write(&path, "alpha\nBETA\ngamma\n").unwrap();
    let fresh = Buffer::new(Some(path)).unwrap();
    let change = buffer.adopt_disk_text(fresh, 10).unwrap();

    assert_eq!(buffer.text().to_string(), "alpha\nBETA\ngamma\n");
    assert_eq!(replay(&change).to_string(), "alpha\nBETA\ngamma\n");
    assert_eq!(
        buffer.selections(),
        [Selection::cursor(1), Selection::cursor(15)]
    );
    assert!(!buffer.dirty());
}

#[test]
fn adopt_disk_text_with_equal_text_only_refreshes_the_saved_state() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let path = file.path().to_owned();
    std::fs::write(&path, "alpha\n").unwrap();
    let mut buffer = Buffer::new(Some(path.clone())).unwrap();
    buffer.set_selections(vec![Selection::cursor(5)]);
    buffer.type_character('x', 10).unwrap();
    assert!(buffer.dirty());

    // The file now holds exactly what the buffer has, so nothing is edited.
    std::fs::write(&path, "alphax\n").unwrap();
    let fresh = Buffer::new(Some(path)).unwrap();
    assert!(buffer.adopt_disk_text(fresh, 10).is_none());

    assert_eq!(buffer.text().to_string(), "alphax\n");
    assert_eq!(buffer.selections(), [Selection::cursor(6)]);
    assert!(!buffer.dirty());
    assert_eq!(buffer.disk_state(), DiskState::Unchanged);
}

#[test]
fn clipboard_line_actions_deduplicate_and_preserve_crlf() {
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "alpha\r\nbeta\r\ngamma").unwrap();
    let mut buffer = Buffer::new(Some(file.path().to_owned())).unwrap();
    buffer.set_selections(vec![
        Selection::cursor(1),
        Selection::cursor(3),
        Selection::cursor(15),
    ]);
    assert_eq!(buffer.clipboard_text().as_deref(), Some("alpha\r\ngamma"));
    buffer.cut_selection(10).unwrap();
    assert_eq!(buffer.text().to_string(), "beta");
    buffer.history(false).unwrap();
    assert_eq!(buffer.text().to_string(), "alpha\r\nbeta\r\ngamma");
    assert_eq!(buffer.selections().len(), 3);
}

#[test]
fn pairs_wrap_selections_and_skip_existing_closers_without_an_edit() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("one\n", Edit::Command, 0);
    buffer.set_selections(vec![Selection { anchor: 3, head: 0 }, Selection::cursor(4)]);
    let edit = buffer.type_character('"', 10).unwrap();
    assert_eq!(replay(&edit), buffer.text);
    assert_eq!(buffer.text.to_string(), "\"one\"\n\"\"");
    assert_eq!(
        buffer.selections(),
        [Selection { anchor: 4, head: 1 }, Selection::cursor(7)]
    );

    buffer.set_selections(vec![Selection::cursor(7)]);
    let version = buffer.version();
    assert!(buffer.type_character('"', 10).is_none());
    assert_eq!(buffer.version(), version);
    assert_eq!(buffer.selections(), [Selection::cursor(8)]);
}

#[test]
fn paired_backspace_coalesces_overlapping_multicursor_deletions() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("()!", Edit::Command, 0);
    buffer.set_selections(vec![Selection::cursor(1), Selection::cursor(2)]);
    let edit = buffer.delete(true, 10).unwrap();
    assert_eq!(replay(&edit), buffer.text);
    assert_eq!(buffer.text.to_string(), "!");
    let undo = buffer.history(false).unwrap();
    assert_eq!(replay(&undo), buffer.text);
    assert_eq!(
        buffer.selections(),
        [Selection::cursor(1), Selection::cursor(2)]
    );
}

#[test]
fn enter_splits_pairs_with_the_configured_indentation_and_crlf() {
    use crate::editing::IndentStyle;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("test.go");
    fs::write(&path, "fn {\r\n  }\r\n").unwrap();
    let mut buffer = Buffer::new(Some(path)).unwrap();
    buffer.configure_editing(
        EditingOptions {
            indent_style: Some(IndentStyle::Tabs),
            tab_size: Some(8.try_into().unwrap()),
            ..EditingOptions::default()
        },
        false,
    );
    buffer.set_selections(vec![Selection::cursor(4)]);
    buffer.type_character('[', 10);
    let edit = buffer.enter(10, |_, _| true).unwrap();
    assert_eq!(replay(&edit), buffer.text);
    assert_eq!(buffer.text.to_string(), "fn {[\r\n\t\r\n]\r\n  }\r\n");
    assert_eq!(buffer.selections(), [Selection::cursor(8)]);
    assert_eq!(buffer.tab_width(), 8);
}

#[test]
fn indent_keeps_reverse_selection_and_excludes_the_following_crlf_line() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("lines.txt");
    let original = "가\r\nb\r\nskip\r\n";
    fs::write(&path, original).unwrap();
    let mut buffer = Buffer::new(Some(path)).unwrap();
    buffer.set_selections(vec![Selection { anchor: 6, head: 0 }]);

    let change = buffer.indent_lines(false, 10).unwrap();
    assert_eq!(change.batches[0].len(), 2);
    assert_eq!(replay(&change), buffer.text);
    assert_eq!(buffer.text.to_string(), "    가\r\n    b\r\nskip\r\n");
    assert_eq!(
        buffer.selections(),
        [Selection {
            anchor: 14,
            head: 0
        }]
    );
    buffer.history(false).unwrap();
    assert_eq!(buffer.text.to_string(), original);
    assert_eq!(buffer.selections(), [Selection { anchor: 6, head: 0 }]);
    buffer.history(true).unwrap();
    buffer.indent_lines(true, 10).unwrap();
    assert_eq!(buffer.text.to_string(), original);
}

#[test]
fn line_edits_deduplicate_cursors_and_unindent_mixed_whitespace_by_one_stop() {
    use crate::editing::IndentStyle;
    let mut buffer = Buffer::new(None).unwrap();
    buffer.configure_editing(
        EditingOptions {
            indent_style: Some(IndentStyle::Tabs),
            ..EditingOptions::default()
        },
        true,
    );
    buffer.type_text("  \talpha\n    \tbeta\n", Edit::Command, 0);
    buffer.set_selections(vec![
        Selection::cursor(4),
        Selection::cursor(6),
        Selection::cursor(15),
    ]);

    let change = buffer.indent_lines(false, 10).unwrap();
    assert_eq!(change.batches[0].len(), 2);
    assert_eq!(buffer.text.to_string(), "\t  \talpha\n\t    \tbeta\n");
    buffer.history(false).unwrap();
    let change = buffer.indent_lines(true, 10).unwrap();
    assert_eq!(change.batches[0].len(), 2);
    assert_eq!(buffer.text.to_string(), "alpha\n\tbeta\n");
    assert_eq!(
        buffer.selections(),
        [
            Selection::cursor(1),
            Selection::cursor(3),
            Selection::cursor(8)
        ]
    );
}

#[test]
fn multicursor_changes_can_be_replayed_in_both_directions() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("한 foo foo", Edit::Command, 0);
    buffer.set_selections(vec![
        Selection { anchor: 2, head: 5 },
        Selection { anchor: 6, head: 9 },
    ]);

    let edit = buffer.type_text("x", Edit::Command, 10).unwrap();
    assert_eq!(
        edit.batches[0]
            .iter()
            .map(|edit| edit.range.clone())
            .collect::<Vec<_>>(),
        [2..5, 6..9]
    );
    assert_eq!(replay(&edit), buffer.text);
    assert_eq!(buffer.text.to_string(), "한 x x");

    let undo = buffer.history(false).unwrap();
    assert_eq!(undo.before_version, edit.after_version);
    assert_eq!(
        undo.batches[0]
            .iter()
            .map(|edit| edit.range.clone())
            .collect::<Vec<_>>(),
        [2..3, 4..5]
    );
    assert_eq!(replay(&undo), buffer.text);
    assert_eq!(buffer.text.to_string(), "한 foo foo");

    let redo = buffer.history(true).unwrap();
    assert_eq!(redo.before_version, undo.after_version);
    assert_eq!(redo.after_version, redo.before_version + 1);
    assert_eq!(replay(&redo), buffer.text);
    assert_eq!(buffer.text.to_string(), "한 x x");
}

#[test]
fn undo_replays_grouped_edits_backwards_and_redo_replays_them_forwards() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("한", Edit::Typing, 10);
    buffer.type_text("b", Edit::Typing, 10);

    let undo = buffer.history(false).unwrap();
    assert_eq!(undo.batches.len(), 2);
    assert_eq!(undo.batches[0][0].range, 1..2);
    assert_eq!(undo.batches[1][0].range, 0..1);
    assert_eq!(replay(&undo), buffer.text);
    assert_eq!(buffer.text.len_chars(), 0);

    let redo = buffer.history(true).unwrap();
    assert_eq!(redo.batches[0][0].range, 0..0);
    assert_eq!(redo.batches[1][0].range, 1..1);
    assert_eq!(replay(&redo), buffer.text);
    assert_eq!(buffer.text.to_string(), "한b");
}

#[test]
fn undo_replays_adjacent_deletions_in_the_original_order() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("abcdef", Edit::Command, 0);
    buffer.set_selections(vec![
        Selection { anchor: 1, head: 3 },
        Selection { anchor: 3, head: 5 },
    ]);

    let cut = buffer.cut_selection(10).unwrap();
    assert_eq!(replay(&cut), buffer.text);
    assert_eq!(buffer.text.to_string(), "af");
    let undo = buffer.history(false).unwrap();
    assert_eq!(undo.batches[0][0].range, 1..1);
    assert_eq!(undo.batches[0][1].range, 1..1);
    assert_eq!(replay(&undo), buffer.text);
    assert_eq!(buffer.text.to_string(), "abcdef");
}

#[test]
fn history_limit_keeps_recent_groups_and_zero_disables_undo() {
    let mut buffer = Buffer::new(None).unwrap();
    for text in ["a", "b", "c", "d"] {
        buffer.type_text(text, Edit::Command, 3);
    }
    for _ in 0..4 {
        buffer.history(false);
    }
    assert_eq!(buffer.text.to_string(), "a");

    for _ in 0..4 {
        buffer.history(true);
    }
    assert_eq!(buffer.text.to_string(), "abcd");

    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("e", Edit::Typing, 0);
    buffer.history(false);
    assert_eq!(buffer.text.to_string(), "e");
}

#[test]
fn cut_uses_the_nonempty_ranges_and_undo_restores_all_selections() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("abc\ndef\nghi", Edit::Command, 1000);
    let selections = vec![
        Selection::cursor(0),
        Selection { anchor: 7, head: 4 },
        Selection { anchor: 8, head: 9 },
    ];
    buffer.set_selections(selections.clone());

    assert_eq!(buffer.selected_text().as_deref(), Some("def\ng"));
    buffer.cut_selection(1000);
    assert_eq!(buffer.text.to_string(), "abc\n\nhi");
    assert_eq!(
        buffer.selections,
        vec![
            Selection::cursor(0),
            Selection::cursor(4),
            Selection::cursor(5)
        ]
    );

    buffer.history(false);
    assert_eq!(buffer.text.to_string(), "abc\ndef\nghi");
    assert_eq!(buffer.selections, selections);
}

#[test]
fn cut_on_the_empty_line_after_a_trailing_newline_removes_that_break() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("abc\ndef\n", Edit::Command, 1000);
    buffer.set_selections(vec![Selection::cursor(8)]);
    buffer.cut_selection(1000);
    assert_eq!(buffer.text.to_string(), "abc\ndef");
}

#[test]
fn crlf_files_keep_crlf_for_replacements_and_copied_selections() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("test.txt");
    fs::write(&path, "a\r\nb\r\n").unwrap();
    let mut buffer = Buffer::new(Some(path)).unwrap();
    buffer.replace_matches(vec![(0..1, "x\ny".into())], 10);
    assert_eq!(buffer.text.to_string(), "x\r\ny\r\nb\r\n");
    buffer.set_selections(vec![
        Selection { anchor: 0, head: 1 },
        Selection { anchor: 3, head: 4 },
    ]);
    assert_eq!(buffer.selected_text().as_deref(), Some("x\r\ny"));
}

#[test]
fn save_preserves_external_changes_until_explicit_overwrite() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("file.txt");
    fs::write(&path, "first\r\nsecond").unwrap();
    let mut buffer = Buffer::new(Some(path.clone())).unwrap();
    buffer.type_text("new\n", Edit::Command, 1000);
    fs::write(&path, "external").unwrap();

    assert!(buffer.disk_changed().unwrap());
    assert!(buffer.save(path.clone(), false, true).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "external");
    assert!(buffer.dirty());

    buffer.save(path.clone(), true, true).unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "new\r\nfirst\r\nsecond");
    assert!(!buffer.disk_changed().unwrap());
    assert!(!buffer.dirty());
}

#[test]
fn disk_state_follows_the_file_from_read_to_save_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    fs::write(&path, "one\n").unwrap();
    let mut buffer = Buffer::new(Some(path.clone())).unwrap();
    assert_eq!(buffer.disk_state(), DiskState::Unchanged);
    // A different length always changes the stamp, even within one timestamp tick.
    fs::write(&path, "two two\n").unwrap();
    assert_eq!(buffer.disk_state(), DiskState::Changed);
    buffer.save(path.clone(), true, true).unwrap();
    assert_eq!(buffer.disk_state(), DiskState::Unchanged);
    fs::remove_file(&path).unwrap();
    assert_eq!(buffer.disk_state(), DiskState::Deleted);
    assert_eq!(
        Buffer::new(None).unwrap().disk_state(),
        DiskState::Unchanged
    );
}

#[test]
fn copied_pieces_go_one_per_cursor_in_position_order_as_one_undo_step() {
    let mut buffer = buffer_with("one two three");
    buffer.set_selections(vec![
        Selection {
            anchor: 8,
            head: 13,
        },
        Selection { anchor: 0, head: 3 },
    ]);
    assert_eq!(
        buffer.selected_pieces(),
        Some(vec!["one".to_owned(), "three".to_owned()])
    );
    // A single selection is not a multi-selection copy.
    buffer.set_selections(vec![Selection { anchor: 0, head: 3 }]);
    assert_eq!(buffer.selected_pieces(), None);

    buffer.set_selections(vec![Selection::cursor(4), Selection::cursor(0)]);
    buffer
        .insert_pieces(&["A".to_owned(), "B".to_owned()], 10)
        .unwrap();
    // The cursor at 0 gets the first piece, and the cursor at 4 the second.
    assert_eq!(buffer.text().to_string(), "Aone Btwo three");
    buffer.history(false).unwrap();
    assert_eq!(buffer.text().to_string(), "one two three");
}

#[test]
fn stdin_text_is_a_dirty_unnamed_buffer_that_keeps_its_line_endings() {
    let buffer = Buffer::from_input("a\r\nb\n");
    assert!(buffer.dirty());
    assert!(buffer.path.is_none());
    assert_eq!(buffer.text().to_string(), "a\r\nb\n");
}

#[test]
fn binary_and_non_utf8_files_are_refused_as_text() {
    let dir = tempfile::tempdir().unwrap();
    let nul = dir.path().join("nul.bin");
    fs::write(&nul, b"abc\0def").unwrap();
    let latin = dir.path().join("latin.txt");
    fs::write(&latin, b"caf\xe9\n").unwrap();
    let text = dir.path().join("text.txt");
    fs::write(&text, "héllo\n").unwrap();

    assert_eq!(check_text_head(&nul), Err(not_text_error(&nul)));
    assert!(check_text_head(&text).is_ok());
    let error = Buffer::new(Some(nul.clone())).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    let error = Buffer::new(Some(latin)).err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    assert_eq!(
        Buffer::new(Some(text)).unwrap().text().to_string(),
        "héllo\n"
    );
}

#[test]
fn horizontal_and_vertical_moves_follow_graphemes_and_visual_columns() {
    // A CRLF file, so that the break is really "\r\n" in the rope.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("graphemes.txt");
    fs::write(&path, "a\t한e\u{301}\tb\r\nxxxxxxxxx\r\n").unwrap();
    let mut buffer = Buffer::new(Some(path)).unwrap();
    // Tab stops are 4 wide by default; 한 is 2 cells; e + U+0301 is one grapheme.
    assert_eq!(buffer.cell_column(6), 8);
    assert_eq!(buffer.cell_column(5), 7);
    assert_eq!(buffer.cell_column(4), 7);

    buffer.set_selections(vec![Selection::cursor(2)]);
    buffer.move_cursor(Direction::Right, false, None);
    assert_eq!(buffer.selections(), [Selection::cursor(3)]);
    buffer.move_cursor(Direction::Right, false, None);
    assert_eq!(buffer.selections(), [Selection::cursor(5)]);
    buffer.move_cursor(Direction::Left, false, None);
    assert_eq!(buffer.selections(), [Selection::cursor(3)]);

    // Column 8 on the next line (which starts at char 9) is char 17.
    buffer.set_selections(vec![Selection::cursor(6)]);
    buffer.move_cursor(Direction::Down, false, None);
    assert_eq!(buffer.selections(), [Selection::cursor(17)]);
    buffer.move_cursor(Direction::LineEnd, false, None);
    assert_eq!(buffer.selections(), [Selection::cursor(18)]);

    // A CRLF break is one grapheme: stepping left from the next line's start skips both chars.
    buffer.set_selections(vec![Selection::cursor(9)]);
    buffer.move_cursor(Direction::Left, false, None);
    assert_eq!(buffer.selections(), [Selection::cursor(7)]);
    buffer.move_cursor(Direction::Right, false, None);
    assert_eq!(buffer.selections(), [Selection::cursor(9)]);
}

fn buffer_with(text: &str) -> Buffer {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text(text, Edit::Command, 0);
    buffer
}

#[test]
fn smart_home_toggles_between_first_word_and_column_zero() {
    let mut buffer = buffer_with("  abc");
    buffer.set_selections(vec![Selection::cursor(5)]);
    buffer.move_cursor(Direction::SmartLineStart, false, None);
    assert_eq!(buffer.selections(), [Selection::cursor(2)]);
    buffer.move_cursor(Direction::SmartLineStart, false, None);
    assert_eq!(buffer.selections(), [Selection::cursor(0)]);
    buffer.move_cursor(Direction::SmartLineStart, false, None);
    assert_eq!(buffer.selections(), [Selection::cursor(2)]);
}

#[test]
fn reindent_turns_spaces_into_tabs_and_keeps_the_remainder_as_spaces() {
    // The default indent is four spaces.
    let mut buffer = buffer_with("def:\n    if x:\n        y\n  z\n     w\n");
    let tabs = Indentation {
        tabs: true,
        width: 4,
    };
    buffer.reindent(tabs, 10).unwrap();
    assert_eq!(
        buffer.text().to_string(),
        "def:\n\tif x:\n\t\ty\n  z\n\t w\n"
    );
    assert!(buffer.indentation().tabs);
    // One undo step restores the text, and the indent is not part of it.
    buffer.history(false).unwrap();
    assert_eq!(
        buffer.text().to_string(),
        "def:\n    if x:\n        y\n  z\n     w\n"
    );
}

#[test]
fn reindent_changes_width_and_converts_tabs_by_visual_width() {
    let mut buffer = buffer_with("a\n    b\n        c\n");
    buffer
        .reindent(
            Indentation {
                tabs: false,
                width: 2,
            },
            0,
        )
        .unwrap();
    assert_eq!(buffer.text().to_string(), "a\n  b\n    c\n");

    let mut buffer = buffer_with("\t\tx\n\t x\n");
    buffer.set_indentation(Indentation {
        tabs: true,
        width: 4,
    });
    buffer
        .reindent(
            Indentation {
                tabs: false,
                width: 2,
            },
            0,
        )
        .unwrap();
    // A tab at column 1 of four is four cells, so the second line is five cells deep.
    assert_eq!(buffer.text().to_string(), "    x\n   x\n");
    assert!(!buffer.indentation().tabs);
}

#[test]
fn surround_wraps_each_selection_and_the_word_under_a_cursor() {
    let mut buffer = buffer_with("ab cd");
    buffer.set_selections(vec![Selection { anchor: 0, head: 2 }, Selection::cursor(4)]);
    buffer.surround('(', ')', 10).unwrap();
    assert_eq!(buffer.text().to_string(), "(ab) (cd)");
    assert_eq!(
        buffer.selections(),
        [
            Selection { anchor: 1, head: 3 },
            Selection { anchor: 6, head: 8 }
        ]
    );
    buffer.history(false).unwrap();
    assert_eq!(buffer.text().to_string(), "ab cd");
}

#[test]
fn rewrite_pairs_replaces_or_removes_the_delimiters_of_the_pair_at_each_cursor() {
    let mut buffer = buffer_with("f(a [b] c)");
    buffer.set_selections(vec![Selection::cursor(5)]);
    let pairs = buffer.enclosing_pairs('[');
    assert_eq!(pairs, [(4, 6)]);
    buffer.rewrite_pairs(&pairs, Some(('{', '}')), 10).unwrap();
    assert_eq!(buffer.text().to_string(), "f(a {b} c)");
    let pairs = buffer.enclosing_pairs('(');
    buffer.rewrite_pairs(&pairs, None, 10).unwrap();
    assert_eq!(buffer.text().to_string(), "fa {b} c");
    assert!(buffer.enclosing_pairs('(').is_empty());
}

#[test]
fn a_new_path_starts_clean_and_saving_into_a_missing_folder_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new.txt");
    let mut buffer = Buffer::new(Some(path.clone())).unwrap();
    assert!(!buffer.dirty());
    buffer.type_text("x", Edit::Command, 0);
    assert!(buffer.dirty());
    let missing = dir.path().join("missing").join("a.txt");
    let error = buffer.save(missing, false, true).unwrap_err();
    assert!(error.to_string().contains("Folder does not exist"));
    buffer.save(path.clone(), false, true).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "x");
}

fn configured(text: &str, options: EditingOptions) -> Buffer {
    let mut buffer = buffer_with(text);
    buffer.configure_editing(options, true);
    buffer
}

#[test]
fn toggle_comment_comments_at_the_smallest_indent_and_skips_blank_lines() {
    let mut buffer = configured(
        "  a\n\n    b\n",
        EditingOptions {
            comment: Some("//".into()),
            ..EditingOptions::default()
        },
    );
    buffer.set_selections(vec![Selection { anchor: 0, head: 9 }]);
    buffer.toggle_comment(10).unwrap();
    assert_eq!(buffer.text().to_string(), "  // a\n\n  //   b\n");
    // Every non-blank line is commented now, so the same selection uncomments.
    buffer.set_selections(vec![Selection {
        anchor: 0,
        head: 13,
    }]);
    buffer.toggle_comment(10).unwrap();
    assert_eq!(buffer.text().to_string(), "  a\n\n    b\n");
    // Each toggle is one undo step.
    buffer.history(false).unwrap();
    assert_eq!(buffer.text().to_string(), "  // a\n\n  //   b\n");
}

#[test]
fn toggle_comment_mixed_lines_are_all_commented_and_cursors_share_one_step() {
    // Loaded from a file, so the CRLF line endings are kept in the text.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    fs::write(&path, "# a\r\nb\r\n").unwrap();
    let mut buffer = Buffer::new(Some(path)).unwrap();
    buffer.configure_editing(
        EditingOptions {
            comment: Some("#".into()),
            ..EditingOptions::default()
        },
        true,
    );
    buffer.set_selections(vec![Selection::cursor(0), Selection::cursor(5)]);
    buffer.toggle_comment(10).unwrap();
    assert_eq!(buffer.text().to_string(), "# # a\r\n# b\r\n");
    buffer.history(false).unwrap();
    assert_eq!(buffer.text().to_string(), "# a\r\nb\r\n");
}

#[test]
fn toggle_comment_uncomments_without_a_space_and_refuses_blank_lines() {
    let mut buffer = configured(
        "#x\n#  y\n",
        EditingOptions {
            comment: Some("#".into()),
            ..EditingOptions::default()
        },
    );
    buffer.set_selections(vec![Selection { anchor: 0, head: 7 }]);
    buffer.toggle_comment(10).unwrap();
    assert_eq!(buffer.text().to_string(), "x\n y\n");

    let mut blank = configured(
        "\n",
        EditingOptions {
            comment: Some("#".into()),
            ..EditingOptions::default()
        },
    );
    assert!(blank.toggle_comment(10).is_none());
    assert_eq!(blank.text().to_string(), "\n");
}

#[test]
fn toggle_comment_wraps_with_block_delimiters_without_a_line_token() {
    let block = EditingOptions {
        block_comment: Some(("<!--".into(), "-->".into())),
        ..EditingOptions::default()
    };
    let mut buffer = configured("<p>x</p>\n", block.clone());
    buffer.set_selections(vec![Selection { anchor: 0, head: 8 }]);
    buffer.toggle_comment(10).unwrap();
    assert_eq!(buffer.text().to_string(), "<!-- <p>x</p> -->\n");
    buffer.set_selections(vec![Selection {
        anchor: 0,
        head: 17,
    }]);
    buffer.toggle_comment(10).unwrap();
    assert_eq!(buffer.text().to_string(), "<p>x</p>\n");

    // Without a selection, the text of the cursor line is wrapped after its indent.
    let mut cursor = configured("  x\n", block);
    cursor.set_selections(vec![Selection::cursor(0)]);
    cursor.toggle_comment(10).unwrap();
    assert_eq!(cursor.text().to_string(), "  <!-- x -->\n");
}

#[test]
fn toggle_comment_does_nothing_without_comment_tokens() {
    let mut buffer = buffer_with("a\n");
    assert_eq!(buffer.comment_tokens(), (None, None));
    assert!(buffer.toggle_comment(10).is_none());
}

#[test]
fn save_hooks_trim_trailing_whitespace_and_add_a_final_newline_in_one_step() {
    let mut buffer = buffer_with("a  \n\tb\t\n  ");
    buffer.configure_editing(
        EditingOptions {
            trim_trailing_whitespace: Some(true),
            ensure_final_newline: Some(true),
            ..EditingOptions::default()
        },
        true,
    );
    buffer.set_selections(vec![Selection::cursor(4)]);
    buffer.save_hooks(10).unwrap();
    assert_eq!(buffer.text().to_string(), "a\n\tb\n");
    buffer.history(false).unwrap();
    assert_eq!(buffer.text().to_string(), "a  \n\tb\t\n  ");

    let mut plain = buffer_with("a  ");
    plain.configure_editing(
        EditingOptions {
            trim_trailing_whitespace: Some(true),
            ensure_final_newline: Some(true),
            ..EditingOptions::default()
        },
        true,
    );
    plain.save_hooks(10).unwrap();
    assert_eq!(plain.text().to_string(), "a\n");
    // Already clean: nothing to change.
    assert!(plain.save_hooks(10).is_none());
}

#[test]
fn save_hooks_do_nothing_unless_enabled() {
    let mut buffer = buffer_with("a  \n\n");
    buffer.configure_editing(
        EditingOptions {
            trim_trailing_whitespace: Some(false),
            trim_final_newline: Some(false),
            ensure_final_newline: Some(false),
            ..EditingOptions::default()
        },
        true,
    );
    assert!(buffer.save_hooks(10).is_none());
    assert!(!buffer.format_on_save());
    assert_eq!(buffer.text().to_string(), "a  \n\n");
}

#[test]
fn save_hooks_final_newline_modes() {
    // (input, trim_final, ensure_final, expected); `None` means the save changes nothing.
    let cases: [(&str, bool, bool, Option<&str>); 9] = [
        ("a\n\n", false, false, None),
        ("a\n\n", true, false, Some("a")),
        ("a\n\n", false, true, None),
        ("a\n\n", true, true, Some("a\n")),
        ("a", false, true, Some("a\n")),
        ("a", true, false, None),
        ("a\r\n\r\n", true, true, Some("a\r\n")),
        ("\n\n", true, true, Some("\n")),
        ("\n\n", true, false, Some("")),
    ];
    for (input, trim_final, ensure_final, expected) in cases {
        let mut buffer = buffer_with(input);
        buffer.crlf = input.contains("\r\n");
        buffer.configure_editing(
            EditingOptions {
                trim_final_newline: Some(trim_final),
                ensure_final_newline: Some(ensure_final),
                ..EditingOptions::default()
            },
            true,
        );
        let changed = buffer.save_hooks(10).is_some();
        let expected_text = expected.unwrap_or(input);
        assert_eq!(buffer.text().to_string(), expected_text, "input {input:?}");
        assert_eq!(changed, expected.is_some(), "input {input:?}");
    }
}

#[test]
fn move_lines_swaps_one_row_and_keeps_selections_on_their_text() {
    let mut buffer = buffer_with("a\nb\nc\n");
    buffer.set_selections(vec![Selection::cursor(2)]);
    buffer.move_lines(true, 10).unwrap();
    assert_eq!(buffer.text().to_string(), "a\nc\nb\n");
    assert_eq!(buffer.selections(), [Selection::cursor(4)]);
    buffer.move_lines(false, 10).unwrap();
    assert_eq!(buffer.text().to_string(), "a\nb\nc\n");
    assert_eq!(buffer.selections(), [Selection::cursor(2)]);
    // One undo step per move.
    buffer.history(false).unwrap();
    assert_eq!(buffer.text().to_string(), "a\nc\nb\n");
    buffer.history(false).unwrap();
    assert_eq!(buffer.text().to_string(), "a\nb\nc\n");
}

#[test]
fn move_lines_moves_a_selected_block_and_refuses_at_the_edges() {
    // Lines 1 and 2 are selected. The selection still covers them after the move.
    let mut buffer = buffer_with("a\nb\nc\nd");
    buffer.set_selections(vec![Selection { anchor: 2, head: 5 }]);
    buffer.move_lines(true, 0).unwrap();
    assert_eq!(buffer.text().to_string(), "a\nd\nb\nc");
    assert_eq!(buffer.selections(), [Selection { anchor: 4, head: 7 }]);
    buffer.move_lines(false, 0).unwrap();
    assert_eq!(buffer.text().to_string(), "a\nb\nc\nd");
    assert_eq!(buffer.selections(), [Selection { anchor: 2, head: 5 }]);

    let mut buffer = buffer_with("a\nb");
    buffer.set_selections(vec![Selection::cursor(0)]);
    assert!(buffer.move_lines(false, 0).is_none());
    buffer.set_selections(vec![Selection::cursor(2)]);
    assert!(buffer.move_lines(true, 0).is_none());
    assert_eq!(buffer.text().to_string(), "a\nb");
}

#[test]
fn move_lines_keeps_line_ends_in_place() {
    // The last line has no line end, so moving across it keeps the file without one.
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("test.txt");
    fs::write(&path, "a\r\nb\r\nc").unwrap();
    let mut buffer = Buffer::new(Some(path)).unwrap();
    buffer.set_selections(vec![Selection::cursor(0)]);
    buffer.move_lines(true, 0).unwrap();
    assert_eq!(buffer.text().to_string(), "b\r\na\r\nc");
    buffer.set_selections(vec![Selection::cursor(4)]);
    buffer.move_lines(true, 0).unwrap();
    assert_eq!(buffer.text().to_string(), "b\r\nc\r\na");
}

#[test]
fn move_lines_handles_several_runs_at_once() {
    let mut buffer = buffer_with("a\nb\nc\nd\ne");
    buffer.set_selections(vec![Selection::cursor(0), Selection::cursor(4)]);
    buffer.move_lines(true, 0).unwrap();
    assert_eq!(buffer.text().to_string(), "b\na\nd\nc\ne");
}

#[test]
fn join_lines_puts_one_space_between_and_trims_the_edges() {
    let mut buffer = buffer_with("a  \n   b\nc");
    buffer.set_selections(vec![Selection::cursor(0)]);
    buffer.join_lines(false, 0);
    assert_eq!(buffer.text().to_string(), "a b\nc");

    let mut buffer = buffer_with("x\ny");
    buffer.set_selections(vec![Selection::cursor(2)]);
    buffer.join_lines(true, 0);
    assert_eq!(buffer.text().to_string(), "x y");

    // A selection that spans lines joins all of them.
    let mut buffer = buffer_with("a\nb\nc");
    buffer.set_selections(vec![Selection { anchor: 0, head: 5 }]);
    buffer.join_lines(false, 0);
    assert_eq!(buffer.text().to_string(), "a b c");
}

#[test]
fn bracket_pair_scan_is_bounded_by_the_limit() {
    let mut buffer = buffer_with("(a)  ");
    buffer.set_selections(vec![Selection::cursor(0)]);
    assert_eq!(buffer.bracket_pair(3), Some((0, 2)));
    assert_eq!(buffer.bracket_pair(2), None);
    buffer.set_selections(vec![Selection::cursor(3)]);
    assert_eq!(buffer.bracket_pair(3), Some((2, 0)));
    assert_eq!(buffer.matching_bracket(), Some(0));
}

#[test]
fn matching_bracket_pairs_nested_brackets_in_both_directions() {
    let mut buffer = buffer_with("f(a[1], {x})");
    buffer.set_selections(vec![Selection::cursor(1)]);
    assert_eq!(buffer.matching_bracket(), Some(11));
    buffer.set_selections(vec![Selection::cursor(3)]);
    assert_eq!(buffer.matching_bracket(), Some(5));
    buffer.set_selections(vec![Selection::cursor(11)]);
    assert_eq!(buffer.matching_bracket(), Some(1));
    // The cursor after `a` still matches the bracket just before it.
    buffer.set_selections(vec![Selection::cursor(2)]);
    assert_eq!(buffer.matching_bracket(), Some(11));
}

#[test]
fn next_occurrence_selects_the_word_then_each_match_in_turn() {
    let mut buffer = buffer_with("foo bar foo");
    buffer.set_selections(vec![Selection::cursor(0)]);
    assert!(buffer.select_next_occurrence());
    assert_eq!(Selection::ranges(buffer.selections()), vec![0..3]);
    assert!(buffer.select_next_occurrence());
    assert_eq!(Selection::ranges(buffer.selections()), vec![0..3, 8..11]);
    assert!(!buffer.select_next_occurrence());
}

#[test]
fn page_moves_by_rows_and_select_lines_grows_by_one_line() {
    let mut buffer = buffer_with("a\nb\nc\nd\ne\n");
    buffer.set_selections(vec![Selection::cursor(0)]);
    buffer.move_pages(true, 3, false, None);
    assert_eq!(buffer.selections(), [Selection::cursor(6)]);

    let mut buffer = buffer_with("one\ntwo\nthree");
    buffer.set_selections(vec![Selection::cursor(1)]);
    buffer.select_lines();
    assert_eq!(Selection::ranges(buffer.selections()), vec![0..4]);
    buffer.select_lines();
    assert_eq!(Selection::ranges(buffer.selections()), vec![0..8]);
}

#[test]
fn delete_to_removes_a_word_or_one_character_at_a_line_end() {
    let mut buffer = buffer_with("foo bar");
    buffer.set_selections(vec![Selection::cursor(0)]);
    buffer.delete_to(Direction::WordRight, 0);
    assert_eq!(buffer.text().to_string(), "bar");

    // At the end of a line, cut-to-line-end removes the line break.
    let mut buffer = buffer_with("ab\ncd");
    buffer.set_selections(vec![Selection::cursor(2)]);
    buffer.delete_to(Direction::LineEnd, 0);
    assert_eq!(buffer.text().to_string(), "abcd");
}

fn encoded(codec: &'static Encoding, bom: bool) -> TextEncoding {
    TextEncoding { codec, bom }
}

#[test]
fn euc_kr_file_is_refused_as_utf8_then_opens_and_saves_in_euc_kr() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("korean.txt");
    let bytes = encode("안녕\n", encoded(encoding_rs::EUC_KR, false)).unwrap();
    fs::write(&path, &bytes).unwrap();

    let error = Buffer::new(Some(path.clone())).err().unwrap();
    assert!(is_not_utf8(&error));
    let mut buffer = Buffer::load(Some(path.clone()), encoding_rs::EUC_KR).unwrap();
    assert_eq!(buffer.text().to_string(), "안녕\n");
    assert_eq!(buffer.encoding(), encoded(encoding_rs::EUC_KR, false));
    buffer.save(path.clone(), true, true).unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn utf16le_with_bom_keeps_the_bom_and_the_byte_order() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wide.txt");
    let bytes = [0xFF, 0xFE, b'h', 0, b'i', 0, b'\n', 0];
    fs::write(&path, bytes).unwrap();

    // A UTF-16 BOM is not binary, even though it has NUL bytes.
    assert!(check_text_head(&path).is_ok());
    let mut buffer = Buffer::load(Some(path.clone()), encoding_rs::UTF_16LE).unwrap();
    assert_eq!(buffer.text().to_string(), "hi\n");
    assert_eq!(buffer.encoding(), encoded(encoding_rs::UTF_16LE, true));
    buffer.set_selections(vec![Selection::cursor(2)]);
    buffer.type_text("!", Edit::Command, 10);
    buffer.save(path.clone(), true, true).unwrap();
    assert_eq!(
        fs::read(&path).unwrap(),
        [0xFF, 0xFE, b'h', 0, b'i', 0, b'!', 0, b'\n', 0]
    );
}

#[test]
fn saving_with_an_encoding_that_cannot_hold_the_text_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("plain.txt");
    fs::write(&path, "old\n").unwrap();
    let mut buffer = Buffer::new(Some(path.clone())).unwrap();
    buffer.type_text("😀", Edit::Command, 10);

    let euc = encoded(encoding_rs::EUC_KR, false);
    assert!(!buffer.can_encode(euc));
    assert!(buffer.save_as(path.clone(), true, euc, true).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "old\n");
    assert!(buffer.dirty());
    assert!(buffer.encoding().is_utf8());

    // A save that succeeds keeps the new encoding.
    let utf16 = encoded(encoding_rs::UTF_16BE, true);
    buffer.save_as(path.clone(), true, utf16, true).unwrap();
    assert_eq!(buffer.encoding(), utf16);
    assert_eq!(fs::read(&path).unwrap()[..2], [0xFE, 0xFF]);
}

#[cfg(unix)]
#[test]
fn saving_through_a_symlink_updates_the_target_and_keeps_the_link() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("real.txt");
    let link = dir.path().join("link.txt");
    fs::write(&target, "old\n").unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let mut buffer = Buffer::new(Some(link.clone())).unwrap();
    buffer.type_text("new ", Edit::Command, 10);
    buffer.save(link.clone(), true, true).unwrap();

    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "new old\n");
    assert_eq!(buffer.path.as_deref(), Some(link.as_path()));
}

#[cfg(unix)]
#[test]
fn saving_a_hard_linked_file_writes_in_place_and_keeps_the_link_count() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    let other = dir.path().join("b.txt");
    fs::write(&path, "old\n").unwrap();
    fs::hard_link(&path, &other).unwrap();

    let mut buffer = Buffer::new(Some(path.clone())).unwrap();
    buffer.type_text("new ", Edit::Command, 10);
    buffer.save(path.clone(), true, true).unwrap();

    assert_eq!(fs::read_to_string(&other).unwrap(), "new old\n");
    assert_eq!(fs::metadata(&path).unwrap().nlink(), 2);
    assert_eq!(
        fs::metadata(&path).unwrap().ino(),
        fs::metadata(&other).unwrap().ino()
    );
}

#[cfg(unix)]
#[test]
fn a_writable_file_in_a_read_only_folder_is_saved_in_place() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("locked");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("a.txt");
    fs::write(&path, "old\n").unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();

    let mut buffer = Buffer::new(Some(path.clone())).unwrap();
    buffer.type_text("new ", Edit::Command, 10);
    let result = buffer.save(path.clone(), true, true);
    // Restore the mode first, so the temporary directory can be removed.
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    result.unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "new old\n");
}

#[cfg(unix)]
#[test]
fn atomic_save_off_rewrites_the_file_in_place_and_keeps_the_inode() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    fs::write(&path, "old\n").unwrap();
    let inode = fs::metadata(&path).unwrap().ino();

    let mut buffer = Buffer::new(Some(path.clone())).unwrap();
    buffer.type_text("new ", Edit::Command, 10);
    buffer.save(path.clone(), true, false).unwrap();

    assert_eq!(fs::read_to_string(&path).unwrap(), "new old\n");
    assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
}

#[cfg(unix)]
#[test]
fn atomic_save_on_replaces_the_file_through_a_rename() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.txt");
    fs::write(&path, "old\n").unwrap();
    let inode = fs::metadata(&path).unwrap().ino();

    let mut buffer = Buffer::new(Some(path.clone())).unwrap();
    buffer.type_text("new ", Edit::Command, 10);
    buffer.save(path.clone(), true, true).unwrap();

    assert_eq!(fs::read_to_string(&path).unwrap(), "new old\n");
    assert_ne!(fs::metadata(&path).unwrap().ino(), inode);
}

#[cfg(unix)]
#[test]
fn atomic_save_off_still_writes_through_a_symlink_to_its_target() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("real.txt");
    let link = dir.path().join("link.txt");
    fs::write(&target, "old\n").unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let mut buffer = Buffer::new(Some(link.clone())).unwrap();
    buffer.type_text("new ", Edit::Command, 10);
    buffer.save(link.clone(), true, false).unwrap();

    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), "new old\n");
}

#[test]
fn detect_indent_handles_markdown_lists_and_space_widths() {
    use crate::editing::DetectedIndent;

    let cases = [
        // Markdown 2-space nested lists, blank lines, and headings.
        (
            "- item\n  - subitem\n  - subitem\n",
            Some(DetectedIndent::Spaces(2)),
        ),
        (
            "# Title\n\n- item 1\n  - sub 1\n    - deep\n- item 2\n  - sub 2\n",
            Some(DetectedIndent::Spaces(2)),
        ),
        ("a\n  b\n  c\nd\n", Some(DetectedIndent::Spaces(2))),
        ("a\n  b\n    c\nd\n", Some(DetectedIndent::Spaces(2))),
        // 3, 4, and 8 space indentation.
        (
            "def f():\n   if a:\n      b()\n   c()\n",
            Some(DetectedIndent::Spaces(3)),
        ),
        (
            "fn main() {\n    if x {\n        y();\n    }\n}\n",
            Some(DetectedIndent::Spaces(4)),
        ),
        ("a\n    b\n        c\nd\n", Some(DetectedIndent::Spaces(4))),
        (
            "rule:\n        cmd1\n                cmd2\n        cmd3\n",
            Some(DetectedIndent::Spaces(8)),
        ),
    ];

    for (text, expected) in cases {
        let buffer = Buffer::from_input(text);
        assert_eq!(buffer.detected_indentation(), expected, "text: {text:?}");
    }
}

#[test]
fn detect_indent_handles_comments_alignment_tabs_and_empty_files() {
    use crate::editing::DetectedIndent;

    // Empty and flat files yield None.
    assert_eq!(Buffer::from_input("").detected_indentation(), None);
    assert_eq!(
        Buffer::from_input("one\ntwo\nthree\n").detected_indentation(),
        None
    );

    // Single-space C block comments alone yield None and do not break 4-space or tab files.
    assert_eq!(
        Buffer::from_input("/*\n * comment\n */\n").detected_indentation(),
        None
    );
    assert_eq!(
        Buffer::from_input(
            "/*\n * comment\n */\nint f() {\n    /*\n     * doc\n     */\n    if (a) {\n        b();\n    }\n}\n"
        )
        .detected_indentation(),
        Some(DetectedIndent::Spaces(4))
    );
    assert_eq!(
        Buffer::from_input("/*\n * doc\n * more\n */\n\treturn 0;\n").detected_indentation(),
        Some(DetectedIndent::Tabs)
    );

    // Wrapped alignment in 4-space code does not trigger false 3-space or 7-space detection.
    assert_eq!(
        Buffer::from_input("def foo(aa,\n       bb):\n    x = 1\n    y = 2\n    z = 3\n")
            .detected_indentation(),
        Some(DetectedIndent::Spaces(4))
    );

    // Tabs vs spaces compare line counts rather than a single transition bucket.
    assert_eq!(
        Buffer::from_input("\ta\n\tb\n\tc\n    d\n").detected_indentation(),
        Some(DetectedIndent::Tabs)
    );
    assert_eq!(
        Buffer::from_input("    a\n    b\n    c\n\td\n").detected_indentation(),
        Some(DetectedIndent::Spaces(4))
    );
}

#[test]
fn editing_options_resolve_detected_indent_against_language_defaults() {
    use crate::editing::{DetectedIndent, IndentStyle};

    // Detected spaces override language tab_size when auto-detection is enabled.
    let mut two_spaces = Buffer::from_input("- item\n  - subitem\n");
    two_spaces.configure_editing(
        EditingOptions {
            indent_style: Some(IndentStyle::Tabs),
            tab_size: Some(8.try_into().unwrap()),
            ..EditingOptions::default()
        },
        true,
    );
    assert_eq!(
        two_spaces.indentation(),
        Indentation {
            tabs: false,
            width: 2
        }
    );

    // Detected tabs use the language's tab_size (or 4 when unset).
    let mut tab_buffer = Buffer::from_input("func main() {\n\treturn\n}\n");
    tab_buffer.configure_editing(
        EditingOptions {
            indent_style: Some(IndentStyle::Spaces),
            tab_size: Some(8.try_into().unwrap()),
            ..EditingOptions::default()
        },
        true,
    );
    assert_eq!(
        tab_buffer.indentation(),
        Indentation {
            tabs: true,
            width: 8
        }
    );
    tab_buffer.configure_editing(EditingOptions::default(), true);
    assert_eq!(
        tab_buffer.indentation(),
        Indentation {
            tabs: true,
            width: 4
        }
    );

    // Unindented files fall back to the language's indent_style and tab_size (or 4).
    let mut empty = Buffer::from_input("package main\n");
    empty.configure_editing(
        EditingOptions {
            indent_style: Some(IndentStyle::Tabs),
            tab_size: Some(8.try_into().unwrap()),
            ..EditingOptions::default()
        },
        true,
    );
    assert_eq!(
        empty.indentation(),
        Indentation {
            tabs: true,
            width: 8
        }
    );
    empty.configure_editing(EditingOptions::default(), true);
    assert_eq!(
        empty.indentation(),
        Indentation {
            tabs: false,
            width: 4
        }
    );

    // auto_detect_indent = false ignores detected indentation.
    two_spaces.configure_editing(
        EditingOptions {
            indent_style: Some(IndentStyle::Tabs),
            tab_size: Some(8.try_into().unwrap()),
            ..EditingOptions::default()
        },
        false,
    );
    assert_eq!(
        two_spaces.detected_indentation(),
        Some(DetectedIndent::Spaces(2))
    );
    assert_eq!(
        two_spaces.indentation(),
        Indentation {
            tabs: true,
            width: 8
        }
    );
}

#[test]
fn adopt_disk_text_updates_detected_and_resolved_indentation() {
    use crate::editing::{DetectedIndent, IndentStyle};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sample.txt");
    fs::write(&path, "a\n    b\n    c\n").unwrap();
    let mut buffer = Buffer::new(Some(path.clone())).unwrap();
    buffer.configure_editing(
        EditingOptions {
            indent_style: Some(IndentStyle::Spaces),
            tab_size: Some(4.try_into().unwrap()),
            ..EditingOptions::default()
        },
        true,
    );
    assert_eq!(
        buffer.detected_indentation(),
        Some(DetectedIndent::Spaces(4))
    );
    assert_eq!(
        buffer.indentation(),
        Indentation {
            tabs: false,
            width: 4
        }
    );

    fs::write(&path, "- item\n  - sub\n  - sub2\n").unwrap();
    let fresh = Buffer::reload(&path, encoding_rs::UTF_8).unwrap();
    buffer.adopt_disk_text(fresh, 10).unwrap();
    assert_eq!(
        buffer.detected_indentation(),
        Some(DetectedIndent::Spaces(2))
    );
    assert_eq!(
        buffer.indentation(),
        Indentation {
            tabs: false,
            width: 2
        }
    );

    fs::write(&path, "main:\n\techo ok\n").unwrap();
    let fresh = Buffer::reload(&path, encoding_rs::UTF_8).unwrap();
    buffer.adopt_disk_text(fresh, 10).unwrap();
    assert_eq!(buffer.detected_indentation(), Some(DetectedIndent::Tabs));
    assert_eq!(
        buffer.indentation(),
        Indentation {
            tabs: true,
            width: 4
        }
    );
}

fn four_space_buffer(text: &str) -> Buffer {
    let mut buffer = Buffer::from_input(text);
    buffer.set_indentation(Indentation {
        tabs: false,
        width: 4,
    });
    buffer
}

#[test]
fn backspace_in_leading_spaces_drops_one_indent_level() {
    // Columns 1..=4 go to 0, 5..=8 go to 4, 9..=12 go to 8.
    for (column, expected) in [(1, 0), (4, 0), (5, 4), (8, 4), (9, 8), (12, 8)] {
        let mut buffer = four_space_buffer(&format!("{}x\n", " ".repeat(12)));
        buffer.set_selections(vec![Selection::cursor(column)]);
        buffer.delete(true, 0).unwrap();
        assert_eq!(buffer.selections(), [Selection::cursor(expected)]);
        assert_eq!(
            buffer.text.to_string(),
            format!("{}x\n", " ".repeat(12 - (column - expected)))
        );
    }
}

#[test]
fn backspace_outside_leading_spaces_deletes_one_character() {
    let mut buffer = four_space_buffer("ab  c\n");
    buffer.set_selections(vec![Selection::cursor(4)]);
    buffer.delete(true, 0).unwrap();
    assert_eq!(buffer.text.to_string(), "ab c\n");

    let mut tabs = Buffer::from_input("\t\tx\n");
    tabs.set_indentation(Indentation {
        tabs: true,
        width: 4,
    });
    tabs.set_selections(vec![Selection::cursor(2)]);
    tabs.delete(true, 0).unwrap();
    assert_eq!(tabs.text.to_string(), "\tx\n");
}

#[test]
fn configured_indentation_ignores_changes_made_in_the_buffer() {
    let mut buffer = Buffer::from_input("one\ntwo\n");
    let configured = buffer.configured_indentation();
    assert_eq!(buffer.indentation(), configured);

    let other = Indentation {
        tabs: !configured.tabs,
        width: configured.width,
    };
    buffer.set_indentation(other);
    assert_eq!(buffer.indentation(), other);
    assert_eq!(buffer.configured_indentation(), configured);
}

#[test]
fn line_pieces_go_below_each_cursor_line_and_cursors_stay_put() {
    let mut buffer = Buffer::from_input("one\ntwo\nthree\n");
    buffer.set_selections(vec![Selection::cursor(1), Selection::cursor(5)]);
    let pieces = buffer.cursor_line_pieces();
    assert_eq!(pieces, vec!["one\n".to_owned(), "two\n".to_owned()]);
    buffer.set_selections(vec![Selection::cursor(0), Selection::cursor(4)]);
    buffer.insert_line_pieces(&pieces, 10).unwrap();
    assert_eq!(buffer.text().to_string(), "one\none\ntwo\ntwo\nthree\n");
    assert_eq!(buffer.selections()[0].head, 0);
    assert_eq!(buffer.selections()[1].head, 4 + "one\n".len());
    buffer.history(false).unwrap();
    assert_eq!(buffer.text().to_string(), "one\ntwo\nthree\n");
}

#[test]
fn line_piece_on_the_last_line_starts_a_new_line() {
    let mut buffer = Buffer::from_input("one\ntwo");
    buffer.set_selections(vec![Selection::cursor(5)]);
    buffer.insert_line_pieces(&["two".to_owned()], 10).unwrap();
    assert_eq!(buffer.text().to_string(), "one\ntwo\ntwo");
}
