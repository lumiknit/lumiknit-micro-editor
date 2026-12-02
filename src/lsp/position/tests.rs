use super::*;
use crate::buffer::{Buffer, Edit, Selection};

#[test]
fn positions_count_negotiated_columns_and_clamp_before_crlf() {
    let text = Rope::from_str("한😀x\r\nnext");
    for (encoding, column) in [
        (Encoding::Utf8, 7),
        (Encoding::Utf16, 3),
        (Encoding::Utf32, 2),
    ] {
        let positions = Positions::of(encoding, &text);
        assert_eq!(positions.position(&text, 2), Position::new(0, column));
        assert_eq!(positions.offset(&text, Position::new(0, column)), Some(2));
        assert_eq!(positions.offset(&text, Position::new(0, 500)), Some(3));
        assert_eq!(positions.offset(&text, Position::new(1, 0)), Some(5));
        assert_eq!(positions.offset(&text, Position::new(2, 0)), None);
    }
}

#[test]
fn lone_carriage_returns_break_lines_like_lsp() {
    // Ropey sees two lines here ("x\r\n" and "y\rz"); LSP sees three: "x", "y", "z".
    let text = Rope::from_str("x\r\ny\rz");
    let positions = Positions::of(Encoding::Utf16, &text);
    assert_eq!(positions.position(&text, 3), Position::new(1, 0));
    assert_eq!(positions.position(&text, 5), Position::new(2, 0));
    assert_eq!(positions.position(&text, 4), Position::new(1, 1));
    assert_eq!(positions.offset(&text, Position::new(1, 0)), Some(3));
    assert_eq!(positions.offset(&text, Position::new(2, 9)), Some(6));
    assert_eq!(positions.offset(&text, Position::new(0, 9)), Some(1));
    assert_eq!(positions.offset(&text, Position::new(3, 0)), None);
}

#[test]
fn cached_lone_cr_flag_selects_the_matching_line_mode() {
    // With the flag off, ropey's CRLF-only line starts are used on text that has no lone CR.
    let text = Rope::from_str("a\r\nb");
    let ropey = Positions::new(Encoding::Utf16, false);
    assert_eq!(ropey.position(&text, 3), Position::new(1, 0));
    assert_eq!(ropey.offset(&text, Position::new(1, 0)), Some(3));
    // Turning the flag on gives the same answers for text without lone CRs.
    let lsp = Positions::new(Encoding::Utf16, true);
    assert_eq!(lsp.position(&text, 3), Position::new(1, 0));
    assert_eq!(lsp.offset(&text, Position::new(1, 0)), Some(3));
}

#[test]
fn incrementally_replays_multicursor_edits_and_undo_in_protocol_order() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("😀a\n😀b", Edit::Command, 10);
    buffer.set_selections(vec![Selection::cursor(1), Selection::cursor(4)]);
    let original = buffer.text().clone();
    let change = buffer.type_text("한\n", Edit::Command, 10).unwrap();
    let updated = buffer.text().clone();
    let changes = Positions::of(Encoding::Utf16, &change.before).changes(&change, &updated);
    assert_eq!(
        changes[0]["range"]["start"],
        json!({ "line": 1, "character": 2 })
    );
    assert_eq!(
        changes[1]["range"]["start"],
        json!({ "line": 0, "character": 2 })
    );
    assert_eq!(replay(original.clone(), &changes), updated);
    let undo = buffer.history(false).unwrap();
    let undo_changes =
        Positions::of(Encoding::Utf16, &undo.before).changes(&undo, buffer.text());
    assert_eq!(replay(updated, &undo_changes), original);
}

fn replay(mut text: Rope, changes: &[Value]) -> Rope {
    let positions = Positions::new(Encoding::Utf16, false);
    for edit in changes {
        let range: Range = serde_json::from_value(edit["range"].clone()).unwrap();
        let start = positions.offset(&text, range.start).unwrap();
        let end = positions.offset(&text, range.end).unwrap();
        text.remove(start..end);
        text.insert(start, edit["text"].as_str().unwrap());
    }
    text
}
