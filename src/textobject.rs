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
mod tests;
