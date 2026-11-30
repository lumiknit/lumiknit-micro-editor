//! Text objects for `select:inside` and `select:around`, and the delimiter pairs that the
//! surround commands work on. Brackets are matched by depth as plain characters, the same
//! way `nav:matching_bracket` matches them. Quotes pair up on the cursor's line.

use crate::{
    buffer::Selection,
    textutil::{is_word_char, line_content_end},
};
use ropey::Rope;
use std::ops::Range;

/// The bracket pairs the editor matches by depth, as (opener, closer). `<` and `>` are left
/// out, since they are often comparison operators. They only work as text object delimiters.
pub const BRACKET_PAIRS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

/// The bracket pair that `ch` opens or closes.
pub fn bracket_pair_of(ch: char) -> Option<(char, char)> {
    BRACKET_PAIRS
        .into_iter()
        .find(|&(open, close)| ch == open || ch == close)
}

/// The closer of the bracket pair that `opener` opens, if it opens one.
pub fn closer_of(opener: char) -> Option<char> {
    BRACKET_PAIRS
        .into_iter()
        .find(|&(open, _)| open == opener)
        .map(|(_, close)| close)
}

/// The delimiter pair a key stands for. `(`, `)` and `b` mean parentheses, and `[`, `{`
/// and `<` (or their closers, or `B` for braces) mean their brackets. Any other character,
/// such as a quote, stands for itself on both sides.
pub fn delimiter_pair(ch: char) -> (char, char) {
    match ch {
        'b' => ('(', ')'),
        'B' => ('{', '}'),
        '<' | '>' => ('<', '>'),
        other => bracket_pair_of(other).unwrap_or((other, other)),
    }
}

/// The offset of the bracket that pairs with the one at `start`, found by depth. An opener
/// is matched forward and a closer backward, at most `limit` characters away. Each nested
/// pair in between is skipped. `None` when `start` is not `open` or `close`, or no partner is
/// in reach.
pub fn matching_offset(
    text: &Rope,
    start: usize,
    (open, close): (char, char),
    limit: usize,
) -> Option<usize> {
    let first = text.get_char(start)?;
    let mut depth = 0usize;
    if first == open {
        for (offset, ch) in text.chars_at(start).enumerate().take(limit) {
            if ch == open {
                depth += 1;
            } else if ch == close {
                depth -= 1;
                if depth == 0 {
                    return Some(start + offset);
                }
            }
        }
    } else if first == close {
        for (offset, ch) in text.chars_at(start + 1).reversed().enumerate().take(limit) {
            if ch == close {
                depth += 1;
            } else if ch == open {
                depth -= 1;
                if depth == 0 {
                    return Some(start - offset);
                }
            }
        }
    }
    None
}

/// The innermost bracket pair that contains `position`, as the offsets of its delimiters.
/// A cursor on a delimiter belongs to that pair.
pub fn enclosing_brackets(
    text: &Rope,
    position: usize,
    open: char,
    close: char,
) -> Option<(usize, usize)> {
    let len = text.len_chars();
    if len == 0 {
        return None;
    }
    let position = position.min(len - 1);
    let opener = if text.char(position) == open {
        position
    } else {
        // Each closer met on the way back opens a nested pair that does not enclose the cursor.
        let mut depth = 0usize;
        (0..position).rev().find(|&index| {
            let ch = text.char(index);
            if ch == close {
                depth += 1;
                false
            } else if ch == open && depth == 0 {
                true
            } else {
                if ch == open {
                    depth -= 1;
                }
                false
            }
        })?
    };
    let closer = matching_offset(text, opener, (open, close), usize::MAX)?;
    (closer >= position).then_some((opener, closer))
}

/// The nearest `delimiter` before `position`, searching the whole text.
fn nearest_before(text: &Rope, position: usize, delimiter: char) -> Option<usize> {
    let position = position.min(text.len_chars());
    let mut chars = text.chars_at(position);
    let mut index = position;
    while let Some(ch) = chars.prev() {
        index -= 1;
        if ch == delimiter {
            return Some(index);
        }
    }
    None
}

/// The nearest `delimiter` at or after `position`, searching the whole text.
fn nearest_after(text: &Rope, position: usize, delimiter: char) -> Option<usize> {
    let position = position.min(text.len_chars());
    text.chars_at(position)
        .position(|ch| ch == delimiter)
        .map(|offset| position + offset)
}

/// The pair for a delimiter that opens and closes with the same character, such as a quote
/// or `:`. It is the nearest `delimiter` on each side of `position`, as in Helix: escapes and
/// line breaks are ignored. A cursor on the delimiter pairs it with the next one, or with the
/// previous one at the end of the text.
pub fn nearest_same_pair(text: &Rope, position: usize, delimiter: char) -> Option<(usize, usize)> {
    let position = position.min(text.len_chars());
    if position < text.len_chars() && text.char(position) == delimiter {
        if let Some(after) = nearest_after(text, position + 1, delimiter) {
            return Some((position, after));
        }
        return nearest_before(text, position, delimiter).map(|before| (before, position));
    }
    Some((
        nearest_before(text, position, delimiter)?,
        nearest_after(text, position, delimiter)?,
    ))
}

/// The pair of delimiters that surrounds `position` for `delimiter`, as offsets.
pub fn surrounding(text: &Rope, position: usize, delimiter: char) -> Option<(usize, usize)> {
    let (open, close) = delimiter_pair(delimiter);
    if open == close {
        nearest_same_pair(text, position, open)
    } else {
        enclosing_brackets(text, position, open, close)
    }
}

/// A word run under `position`. `big` makes a run any non-whitespace text (`W`). Around a
/// word, the run takes the spaces after it, or the spaces before it at the end of a line.
fn word_object(text: &Rope, position: usize, big: bool, around: bool) -> Option<Range<usize>> {
    let len = text.len_chars();
    if len == 0 {
        return None;
    }
    let position = position.min(len - 1);
    let class = |ch: char| {
        if ch.is_whitespace() {
            0
        } else if big || is_word_char(ch) {
            1
        } else {
            2
        }
    };
    let blank = |ch: char| ch == ' ' || ch == '\t';
    let kind = class(text.char(position));
    let mut start = position;
    while start > 0 && class(text.char(start - 1)) == kind {
        start -= 1;
    }
    let mut end = position + 1;
    while end < len && class(text.char(end)) == kind {
        end += 1;
    }
    if !around || kind == 0 {
        return Some(start..end);
    }
    let mut trailing = end;
    while trailing < len && blank(text.char(trailing)) {
        trailing += 1;
    }
    if trailing > end {
        return Some(start..trailing);
    }
    let mut leading = start;
    while leading > 0 && blank(text.char(leading - 1)) {
        leading -= 1;
    }
    Some(leading..end)
}

/// A paragraph: the lines around `position` that are all blank or all not blank. Around a
/// paragraph, the blank lines after it come too, or the blank lines before it when none follow.
fn paragraph_object(text: &Rope, position: usize, around: bool) -> Option<Range<usize>> {
    let len = text.len_chars();
    let position = position.min(len.saturating_sub(1));
    let lines = text.len_lines();
    let blank = |line: usize| text.line(line).chars().all(char::is_whitespace);
    let line = text.char_to_line(position);
    let kind = blank(line);
    let mut first = line;
    while first > 0 && blank(first - 1) == kind {
        first -= 1;
    }
    let mut last = line;
    while last + 1 < lines && blank(last + 1) == kind {
        last += 1;
    }
    if around && !kind {
        let mut end = last;
        while end + 1 < lines && blank(end + 1) {
            end += 1;
        }
        if end > last {
            last = end;
        } else {
            while first > 0 && blank(first - 1) {
                first -= 1;
            }
        }
    }
    let start = text.line_to_char(first);
    if around {
        let stop = if last + 1 < lines {
            text.line_to_char(last + 1)
        } else {
            len
        };
        Some(start..stop)
    } else {
        Some(start..line_content_end(text, last))
    }
}

/// The range of object `object` at `position`. `around` picks the `a` form, which includes
/// the delimiters, trailing spaces, or blank lines. Returns `None` when there is no such
/// object here.
///
/// Objects: `w` word, `W` WORD, `p` paragraph, `(` `)` `b`, `[` `]`, `{` `}` `B`, `<` `>`,
/// and the same-character pairs `"`, `'`, `` ` `` and `:`.
pub fn object_range(
    text: &Rope,
    position: usize,
    object: char,
    around: bool,
) -> Option<Range<usize>> {
    let pair = |(open, close): (usize, usize)| {
        if around {
            open..close + 1
        } else {
            open + 1..close
        }
    };
    match object {
        'w' => word_object(text, position, false, around),
        'W' => word_object(text, position, true, around),
        'p' => paragraph_object(text, position, around),
        '(' | ')' | 'b' | '[' | ']' | '{' | '}' | 'B' | '<' | '>' => {
            let (open, close) = delimiter_pair(object);
            enclosing_brackets(text, position, open, close).map(pair)
        }
        // Any other character is a same-character pair, as in Helix: quotes, `:`, `-`, `|`, ...
        _ => nearest_same_pair(text, position, object).map(pair),
    }
}

/// Moves each selection to the object at its head. Selections without an object keep their
/// place. Returns `None` when no selection has the object.
pub fn select_objects(
    text: &Rope,
    selections: &[Selection],
    object: char,
    around: bool,
) -> Option<Vec<Selection>> {
    let mut found = false;
    let next = selections
        .iter()
        .map(
            |&selection| match object_range(text, selection.head, object, around) {
                Some(range) => {
                    found = true;
                    if selection.anchor <= selection.head {
                        Selection {
                            anchor: range.start,
                            head: range.end,
                        }
                    } else {
                        Selection {
                            anchor: range.end,
                            head: range.start,
                        }
                    }
                }
                None => selection,
            },
        )
        .collect();
    found.then_some(next)
}

#[cfg(test)]
mod tests {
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
}
