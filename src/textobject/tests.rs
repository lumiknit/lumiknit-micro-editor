use super::*;

fn rope(text: &str) -> Rope {
    Rope::from_str(text)
}

#[test]
fn brackets_pick_the_innermost_pair_around_the_cursor() {
    // f(a, (b), c)
    let text = rope("f(a, (b), c)");
    assert_eq!(object_range(&text, 6, 'b', false), Some(6..7));
    assert_eq!(object_range(&text, 6, 'b', true), Some(5..8));
    assert_eq!(object_range(&text, 2, '(', false), Some(2..11));
    // A cursor on a closer belongs to its own pair.
    assert_eq!(object_range(&text, 7, '(', true), Some(5..8));
    // Outside every pair there is no object.
    assert_eq!(object_range(&rope("(a) b"), 4, 'b', false), None);
}

#[test]
fn brackets_of_other_kinds_are_matched_separately() {
    let text = rope("[x {y} z]");
    assert_eq!(object_range(&text, 4, 'B', true), Some(3..6));
    assert_eq!(object_range(&text, 4, '[', false), Some(1..8));
    assert_eq!(object_range(&text, 4, '<', false), None);
    assert_eq!(delimiter_pair('B'), ('{', '}'));
    assert_eq!(delimiter_pair('"'), ('"', '"'));
}

#[test]
fn quotes_pair_with_the_nearest_quote_on_each_side() {
    // say "hi" and 'x'
    let text = rope("say \"hi\" and 'x'");
    assert_eq!(object_range(&text, 5, '"', false), Some(5..7));
    assert_eq!(object_range(&text, 5, '"', true), Some(4..8));
    assert_eq!(object_range(&text, 14, '\'', false), Some(14..15));
    // No quote after the cursor, so there is no pair.
    assert_eq!(object_range(&text, 10, '"', false), None);
    // Pairs may span lines, as in Helix.
    let multi = rope("\"a\nb\"");
    assert_eq!(object_range(&multi, 1, '"', false), Some(1..4));
}

#[test]
fn escapes_are_ignored_like_helix() {
    // "a\"b" c: the escaped quote closes the pair.
    let text = rope("\"a\\\"b\" c");
    assert_eq!(object_range(&text, 1, '"', false), Some(1..3));
    assert_eq!(object_range(&text, 1, '"', true), Some(0..4));
}

#[test]
fn colon_pairs_with_the_nearest_colon_on_each_side() {
    // ::abc::
    let text = rope("::abc::");
    assert_eq!(object_range(&text, 3, ':', false), Some(2..5));
    assert_eq!(object_range(&text, 3, ':', true), Some(1..6));
    // On a delimiter, the pair goes to the next one.
    assert_eq!(object_range(&text, 0, ':', false), Some(1..1));
}

#[test]
fn any_other_character_pairs_with_itself() {
    // a-b-c|d|e
    let text = rope("a-b-c|d|e");
    assert_eq!(object_range(&text, 2, '-', false), Some(2..3));
    assert_eq!(object_range(&text, 2, '-', true), Some(1..4));
    assert_eq!(object_range(&text, 6, '|', false), Some(6..7));
    // Before the first `-` or after the last `|` there is no pair.
    assert_eq!(object_range(&text, 0, '-', false), None);
    assert_eq!(object_range(&text, 8, '|', false), None);
}

#[test]
fn word_around_takes_the_trailing_spaces_or_else_the_leading_ones() {
    let text = rope("foo  bar baz");
    assert_eq!(object_range(&text, 5, 'w', false), Some(5..8));
    assert_eq!(object_range(&text, 5, 'w', true), Some(5..9));
    assert_eq!(object_range(&text, 0, 'w', true), Some(0..5));
    // No trailing spaces at the end of the text, so the leading spaces come along.
    let text = rope("x  bar");
    assert_eq!(object_range(&text, 3, 'w', true), Some(1..6));
}

#[test]
fn big_word_is_any_run_of_non_whitespace() {
    let text = rope("a.b-c d");
    assert_eq!(object_range(&text, 2, 'W', false), Some(0..5));
    assert_eq!(object_range(&text, 2, 'w', false), Some(2..3));
}

#[test]
fn paragraph_is_the_block_of_lines_with_the_same_blankness() {
    let text = rope("a\nb\n\nc");
    assert_eq!(object_range(&text, 0, 'p', false), Some(0..3));
    assert_eq!(object_range(&text, 0, 'p', true), Some(0..5));
    assert_eq!(object_range(&text, 4, 'p', false), Some(4..4));
    assert_eq!(object_range(&text, 5, 'p', true), Some(4..6));
}

#[test]
fn multiple_cursors_each_select_their_own_object() {
    let text = rope("(a) (bb)");
    let cursors = [Selection::cursor(1), Selection::cursor(6)];
    let selected = select_objects(&text, &cursors, 'b', false).unwrap();
    assert_eq!(
        selected,
        [
            Selection { anchor: 1, head: 2 },
            Selection { anchor: 5, head: 7 },
        ]
    );
    // A cursor without the object keeps its place, and no object at all is `None`.
    let mixed = [Selection::cursor(3), Selection::cursor(6)];
    let selected = select_objects(&text, &mixed, '(', false).unwrap();
    assert_eq!(selected[0], Selection::cursor(3));
    assert_eq!(selected[1], Selection { anchor: 5, head: 7 });
    assert!(select_objects(&text, &[Selection::cursor(3)], '(', false).is_none());
}

#[test]
fn surrounding_finds_the_pair_for_either_delimiter_character() {
    let text = rope("x(\"y\")");
    assert_eq!(surrounding(&text, 3, ')'), Some((1, 5)));
    assert_eq!(surrounding(&text, 3, '"'), Some((2, 4)));
    assert_eq!(surrounding(&text, 3, '['), None);
}
