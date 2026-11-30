//! Text primitives shared by the buffer, the layout and the LSP position code.
//!
//! Grapheme and column helpers walk `RopeSlice` chunks instead of copying lines into
//! `String`s, so cursor movement costs O(log n) plus the graphemes it actually visits.

use ropey::{Rope, RopeSlice};
use std::{borrow::Cow, ops::Range};
use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete, UnicodeSegmentation};
use unicode_width::UnicodeWidthStr;

/// Visual width of one grapheme that starts at `column`.
///
/// Tabs advance to the next tab stop, control characters take one cell, and everything
/// else uses `unicode-width` with a minimum of one cell.
pub fn cell_width(glyph: &str, column: usize, tab_width: usize) -> usize {
    match glyph {
        "\t" => {
            let tab_width = tab_width.max(1);
            tab_width - column % tab_width
        }
        _ if glyph.chars().any(char::is_control) => 1,
        _ => glyph.width().max(1),
    }
}

/// Visual width of a whole string starting at column 0.
pub fn display_width(text: &str, tab_width: usize) -> usize {
    text.graphemes(true).fold(0, |column, glyph| {
        column + cell_width(glyph, column, tab_width)
    })
}

pub fn is_indent(ch: char) -> bool {
    matches!(ch, ' ' | '\t')
}

/// Number of chars of `line` before its line terminator (`\n` or `\r\n`).
///
/// Ropey only splits lines at LF and CRLF, so a lone CR is kept as line content.
pub fn line_content_len(line: RopeSlice) -> usize {
    let len = line.len_chars();
    if len >= 1 && line.char(len - 1) == '\n' {
        if len >= 2 && line.char(len - 2) == '\r' {
            len - 2
        } else {
            len - 1
        }
    } else {
        len
    }
}

/// Absolute char index just past the content of `line`, before its line terminator.
pub fn line_content_end(text: &Rope, line: usize) -> usize {
    text.line_to_char(line) + line_content_len(text.line(line))
}

/// Whether a CR followed by `next` is a lone CR, which LSP counts as a line break while
/// ropey does not. `None` means the CR is at the end of the text.
pub fn cr_ends_line(next: Option<char>) -> bool {
    next != Some('\n')
}

/// The kind of a line break. A lone CR is a break for LSP and for text rewriting, but ropey
/// keeps it as content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineBreak {
    Crlf,
    Lf,
    LoneCr,
}

/// Calls `visit` with the kind of each line break in `chars`, in order, until it returns
/// `false`. This is the one place that decides what a CR means.
pub fn each_line_break(
    chars: impl Iterator<Item = char>,
    mut visit: impl FnMut(LineBreak) -> bool,
) {
    let mut chars = chars.peekable();
    while let Some(ch) = chars.next() {
        if let Some(kind) = line_break_starting_at(ch, &mut chars)
            && !visit(kind)
        {
            return;
        }
    }
}

/// Classifies `ch` as a line break when it is one, consuming the LF of a CRLF from `chars`.
fn line_break_starting_at(
    ch: char,
    chars: &mut std::iter::Peekable<impl Iterator<Item = char>>,
) -> Option<LineBreak> {
    match ch {
        '\n' => Some(LineBreak::Lf),
        '\r' if chars.next_if_eq(&'\n').is_some() => Some(LineBreak::Crlf),
        '\r' => Some(LineBreak::LoneCr),
        _ => None,
    }
}

/// Rewrites every line break in `text` (CRLF, LF, or lone CR) as `eol`.
pub fn with_line_breaks(text: &str, eol: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if line_break_starting_at(ch, &mut chars).is_some() {
            output.push_str(eol);
        } else {
            output.push(ch);
        }
    }
    output
}

/// Scans one chunk of text for a lone CR. `pending_cr` carries over whether the previous
/// chunk ended in a CR, so a CR at the end of one chunk is checked against the next one.
/// Returns `true` on a lone CR; a chunk that ends in CR leaves `pending_cr` set.
pub fn scan_lone_cr(chunk: &str, pending_cr: &mut bool) -> bool {
    if chunk.is_empty() {
        return false;
    }
    if *pending_cr && cr_ends_line(chunk.chars().next()) {
        return true;
    }
    // A CR at the end of the chunk is left to `pending_cr`.
    let bytes = chunk.as_bytes();
    for (index, _) in chunk.match_indices('\r') {
        if bytes.get(index + 1).is_some_and(|&next| next != b'\n') {
            return true;
        }
    }
    *pending_cr = chunk.ends_with('\r');
    false
}

/// Whether `text` has a CR that is not part of a CRLF pair, counting a CR at the very end
/// as lone. Use this for a standalone string such as inserted text.
pub fn contains_lone_cr_str(text: &str) -> bool {
    let mut pending_cr = false;
    scan_lone_cr(text, &mut pending_cr) || pending_cr
}

/// Whether `text` has a CR that is not part of a CRLF pair. LSP counts such a CR as a line
/// break, while ropey does not.
///
/// Scans chunk by chunk, so a CR at the end of one chunk is checked against the start of the next.
pub fn contains_lone_cr(text: &Rope) -> bool {
    let mut pending_cr = false;
    text.chunks()
        .any(|chunk| scan_lone_cr(chunk, &mut pending_cr))
        || pending_cr
}

/// Whether char index `offset` lies between the CR and LF of a CRLF pair.
pub fn splits_crlf(text: &Rope, offset: usize) -> bool {
    offset > 0 && text.get_char(offset - 1) == Some('\r') && text.get_char(offset) == Some('\n')
}

/// Word character for completion and prefix matching: alphanumerics and `_`.
pub fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Range of word characters (see [`is_word_char`]) that touch char index `offset`, on both
/// sides. Empty when the characters around `offset` are not word characters.
pub fn word_range(text: &Rope, offset: usize) -> Range<usize> {
    let mut start = offset;
    let mut end = offset;
    while start > 0 && is_word_char(text.char(start - 1)) {
        start -= 1;
    }
    while text.get_char(end).is_some_and(is_word_char) {
        end += 1;
    }
    start..end
}

/// Class used by word motions. A word run, a punctuation run, and a whitespace run each
/// count as one unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharClass {
    Word,
    Punct,
    Space,
}

pub fn char_class(ch: char) -> CharClass {
    if is_word_char(ch) {
        CharClass::Word
    } else if ch.is_whitespace() {
        CharClass::Space
    } else {
        CharClass::Punct
    }
}

fn class_at(text: &Rope, index: usize) -> Option<CharClass> {
    text.get_char(index).map(char_class)
}

/// The UAX #29 word segment that contains char index `index` of `text`. Used for double-click
/// selection, so `don't` is one segment and runs of spaces or punctuation are their own
/// segments. Returns `index..index` when `index` is past the end of `text`.
pub fn word_segment_at(text: &str, index: usize) -> Range<usize> {
    let Some((byte, _)) = text.char_indices().nth(index) else {
        return index..index;
    };
    let Some((start, segment)) = text
        .split_word_bound_indices()
        .find(|(start, segment)| *start <= byte && byte < start + segment.len())
    else {
        return index..index;
    };
    let first = text[..start].chars().count();
    first..first + segment.chars().count()
}

/// Start of the word before char index `index`. Skips whitespace first, then the run of
/// one class, so `foo.bar|` goes to `bar`, then `.`, then `foo`.
pub fn word_left(text: &Rope, index: usize) -> usize {
    let mut i = index.min(text.len_chars());
    while i > 0 && class_at(text, i - 1) == Some(CharClass::Space) {
        i -= 1;
    }
    let Some(class) = (i > 0).then(|| class_at(text, i - 1)).flatten() else {
        return i;
    };
    while i > 0 && class_at(text, i - 1) == Some(class) {
        i -= 1;
    }
    i
}

/// Start of the next word after char index `index`. Skips the run at the cursor, then the
/// whitespace after it, so the result is the start of the next word or punctuation run.
pub fn word_right(text: &Rope, index: usize) -> usize {
    let len = text.len_chars();
    let mut i = index.min(len);
    if let Some(class) = class_at(text, i)
        && class != CharClass::Space
    {
        while class_at(text, i) == Some(class) {
            i += 1;
        }
    }
    while class_at(text, i) == Some(CharClass::Space) {
        i += 1;
    }
    i
}

/// Whether a subword (camelCase hump, digit run, or `_`) starts at char index `index`.
/// Callers pass `index >= 1` where `index - 1` and `index` are word characters.
fn subword_break(text: &Rope, index: usize) -> bool {
    let prev = text.char(index - 1);
    let cur = text.char(index);
    let next = text.get_char(index + 1);
    if prev == '_' || cur == '_' {
        return true;
    }
    if prev.is_numeric() != cur.is_numeric() {
        return true;
    }
    if prev.is_lowercase() && cur.is_uppercase() {
        return true;
    }
    // `HTTPServer`: the `S` starts a new subword because `e` follows it.
    prev.is_uppercase() && cur.is_uppercase() && next.is_some_and(char::is_lowercase)
}

/// End of the next subword after char index `index`. Non-word characters are skipped
/// first, so `fooBar|Baz` goes to `fooBarBaz`, and `foo_|bar` to `foo_bar`.
pub fn subword_right(text: &Rope, index: usize) -> usize {
    let len = text.len_chars();
    let mut i = index.min(len);
    while i < len && class_at(text, i) != Some(CharClass::Word) {
        i += 1;
    }
    if i >= len {
        return len;
    }
    i += 1;
    while i < len && class_at(text, i) == Some(CharClass::Word) && !subword_break(text, i) {
        i += 1;
    }
    i
}

/// Start of the previous subword before char index `index`. Mirror of [`subword_right`].
pub fn subword_left(text: &Rope, index: usize) -> usize {
    let mut i = index.min(text.len_chars());
    while i > 0 && class_at(text, i - 1) != Some(CharClass::Word) {
        i -= 1;
    }
    if i == 0 {
        return 0;
    }
    i -= 1;
    while i > 0 && class_at(text, i - 1) == Some(CharClass::Word) && !subword_break(text, i) {
        i -= 1;
    }
    i
}

/// Next grapheme boundary strictly after byte `byte`, or the slice length.
fn next_boundary_byte(slice: RopeSlice, byte: usize) -> usize {
    let total = slice.len_bytes();
    if byte >= total {
        return total;
    }
    let (mut chunk, mut chunk_start, _, _) = slice.chunk_at_byte(byte);
    let mut cursor = GraphemeCursor::new(byte, total, true);
    loop {
        match cursor.next_boundary(chunk, chunk_start) {
            Ok(Some(next)) => return next,
            Ok(None) => return total,
            Err(GraphemeIncomplete::NextChunk) => {
                chunk_start += chunk.len();
                chunk = slice.chunk_at_byte(chunk_start).0;
            }
            Err(GraphemeIncomplete::PreContext(end)) => {
                let (context, context_start, _, _) = slice.chunk_at_byte(end - 1);
                cursor.provide_context(context, context_start);
            }
            // `InvalidOffset` and `PrevChunk` cannot happen for a forward scan from a char
            // boundary; advance one char rather than looping forever if they ever do.
            Err(_) => {
                let char_idx = slice.byte_to_char(byte);
                return slice.char_to_byte((char_idx + 1).min(slice.len_chars()));
            }
        }
    }
}

/// Previous grapheme boundary strictly before byte `byte`, or 0.
fn prev_boundary_byte(slice: RopeSlice, byte: usize) -> usize {
    if byte == 0 {
        return 0;
    }
    let total = slice.len_bytes();
    let (mut chunk, mut chunk_start, _, _) = slice.chunk_at_byte(byte.min(total));
    let mut cursor = GraphemeCursor::new(byte.min(total), total, true);
    loop {
        match cursor.prev_boundary(chunk, chunk_start) {
            Ok(Some(prev)) => return prev,
            Ok(None) => return 0,
            Err(GraphemeIncomplete::PrevChunk) => {
                let (previous, previous_start, _, _) = slice.chunk_at_byte(chunk_start - 1);
                chunk = previous;
                chunk_start = previous_start;
            }
            Err(GraphemeIncomplete::PreContext(end)) => {
                let (context, context_start, _, _) = slice.chunk_at_byte(end - 1);
                cursor.provide_context(context, context_start);
            }
            Err(_) => {
                let char_idx = slice.byte_to_char(byte);
                return slice.char_to_byte(char_idx.saturating_sub(1));
            }
        }
    }
}

/// First grapheme boundary strictly after `char_idx` (the slice length if there is none).
pub fn next_grapheme_boundary(slice: RopeSlice, char_idx: usize) -> usize {
    if char_idx >= slice.len_chars() {
        return slice.len_chars();
    }
    let next = next_boundary_byte(slice, slice.char_to_byte(char_idx));
    slice.byte_to_char(next)
}

/// Last grapheme boundary strictly before `char_idx` (0 if there is none).
pub fn prev_grapheme_boundary(slice: RopeSlice, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    let byte = slice.char_to_byte(char_idx.min(slice.len_chars()));
    slice.byte_to_char(prev_boundary_byte(slice, byte))
}

/// `char_idx` itself when it starts a grapheme cluster, otherwise the next boundary after it.
pub fn ceil_grapheme_boundary(slice: RopeSlice, char_idx: usize) -> usize {
    if char_idx == 0 || char_idx >= slice.len_chars() {
        char_idx.min(slice.len_chars())
    } else {
        // The first boundary after `char_idx - 1` is the first one at or after `char_idx`.
        next_grapheme_boundary(slice, char_idx - 1)
    }
}

/// A grapheme cluster. `start` (chars) and `byte` are relative to the iterated slice.
pub struct Grapheme<'a> {
    pub start: usize,
    pub byte: usize,
    pub chars: usize,
    /// Borrowed when the cluster lies inside one rope chunk, which is the common case.
    pub text: Cow<'a, str>,
}

/// Iterator over the grapheme clusters of a rope slice, chunk by chunk.
pub struct Graphemes<'a> {
    slice: RopeSlice<'a>,
    byte: usize,
    start: usize,
}

pub fn graphemes(slice: RopeSlice<'_>) -> Graphemes<'_> {
    Graphemes {
        slice,
        byte: 0,
        start: 0,
    }
}

impl<'a> Iterator for Graphemes<'a> {
    type Item = Grapheme<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.byte >= self.slice.len_bytes() {
            return None;
        }
        let end = next_boundary_byte(self.slice, self.byte);
        let piece = self.slice.byte_slice(self.byte..end);
        let chars = piece.len_chars();
        let text = match piece.as_str() {
            Some(text) => Cow::Borrowed(text),
            None => Cow::Owned(piece.to_string()),
        };
        let grapheme = Grapheme {
            start: self.start,
            byte: self.byte,
            chars,
            text,
        };
        self.byte = end;
        self.start += chars;
        Some(grapheme)
    }
}

/// `(start char, column, width)` of one cell, in order.
pub type Span = (usize, usize, usize);

/// Cells of `slice` laid out from column 0 with tab stops of `tab_width`.
pub fn cells(slice: RopeSlice<'_>, tab_width: usize) -> impl Iterator<Item = Span> + '_ {
    let mut column = 0;
    graphemes(slice).map(move |grapheme| {
        let width = cell_width(&grapheme.text, column, tab_width);
        let span = (grapheme.start, column, width);
        column += width;
        span
    })
}

/// Start of the first cell whose right edge lies past `goal`.
///
/// A cell that straddles `goal` counts, so a click inside a wide grapheme lands on it.
/// `None` means every cell ends at or before `goal`.
pub fn first_cell_past(spans: impl IntoIterator<Item = Span>, goal: usize) -> Option<usize> {
    spans
        .into_iter()
        .find(|&(_, column, width)| column + width > goal)
        .map(|(start, _, _)| start)
}

/// Char offset (relative to `slice`) of the cell at visual column `goal`, clamped to the
/// slice length. Pass a slice without its line terminator to stop at the line content.
pub fn offset_at_column(slice: RopeSlice<'_>, tab_width: usize, goal: usize) -> usize {
    first_cell_past(cells(slice, tab_width), goal).unwrap_or(slice.len_chars())
}

/// Visual column of char offset `target` (relative to `slice`).
///
/// This is the column where the first cell starting at or after `target` begins, so an
/// offset inside a grapheme reports the column after that grapheme. Offsets past the last
/// cell report the total width.
pub fn column_at(slice: RopeSlice<'_>, tab_width: usize, target: usize) -> usize {
    let mut end = 0;
    for (start, column, width) in cells(slice, tab_width) {
        if start >= target {
            return column;
        }
        end = column + width;
    }
    end
}

/// Parses a 1-based line or column number. Zero, negative, and non-numeric text are `None`.
pub fn parse_one_based(text: &str) -> Option<usize> {
    text.parse::<usize>().ok().filter(|&number| number >= 1)
}

/// Splits a typed location: `path`, `path:LINE`, or `path:LINE:COL`, with 1-based numbers.
///
/// Only numeric suffixes are taken, so `weird:name` stays whole and `C:\dir\a.rs` keeps
/// its drive letter. A trailing `:` is dropped. An empty path is kept, so `:34` means
/// line 34 of the current file. Returns the path part, the line, and the column.
pub fn parse_location(input: &str) -> (&str, Option<usize>, Option<usize>) {
    let number = parse_one_based;
    let is_drive = |path: &str| path.len() == 1 && path.as_bytes()[0].is_ascii_alphabetic();
    let text = input.trim_end_matches(':');
    let Some((head, last)) = text.rsplit_once(':') else {
        return (text, None, None);
    };
    let Some(last) = number(last) else {
        return (text, None, None);
    };
    if let Some((path, middle)) = head.rsplit_once(':')
        && let Some(line) = number(middle)
        && !is_drive(path)
    {
        return (path, Some(line), Some(last));
    }
    if is_drive(head) {
        return (text, None, None);
    }
    (head, Some(last), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_segmentation::UnicodeSegmentation;

    #[test]
    fn parse_location_takes_only_numeric_suffixes() {
        assert_eq!(parse_location("main.go"), ("main.go", None, None));
        assert_eq!(parse_location("main.go:34"), ("main.go", Some(34), None));
        assert_eq!(
            parse_location("main.go:34:3"),
            ("main.go", Some(34), Some(3))
        );
        assert_eq!(parse_location("weird:name"), ("weird:name", None, None));
        assert_eq!(parse_location("a.rs:0"), ("a.rs:0", None, None));
        assert_eq!(parse_location("a.rs:x:3"), ("a.rs:x", Some(3), None));
        assert_eq!(parse_location(":34"), ("", Some(34), None));
    }

    #[test]
    fn parse_location_drops_trailing_colons() {
        assert_eq!(parse_location("main.go:"), ("main.go", None, None));
        assert_eq!(parse_location("main.go:12:"), ("main.go", Some(12), None));
        assert_eq!(parse_location("trailing::"), ("trailing", None, None));
    }

    #[test]
    fn parse_location_keeps_windows_drive_letters() {
        assert_eq!(parse_location(r"C:\src\a.rs"), (r"C:\src\a.rs", None, None));
        assert_eq!(
            parse_location(r"C:\src\a.rs:9"),
            (r"C:\src\a.rs", Some(9), None)
        );
        assert_eq!(
            parse_location(r"C:\src\a.rs:9:2"),
            (r"C:\src\a.rs", Some(9), Some(2))
        );
        assert_eq!(parse_location("C:12"), ("C:12", None, None));
    }

    /// Builds a rope one char at a time so that it is split into many chunks.
    fn chunky_rope(text: &str) -> Rope {
        let mut rope = Rope::new();
        let mut buf = [0; 4];
        for ch in text.chars() {
            let at = rope.len_chars();
            rope.insert(at, ch.encode_utf8(&mut buf));
        }
        rope
    }

    /// `chunky_rope` for long text, checking that the rope really has several chunks.
    fn long_rope(text: &str) -> Rope {
        let rope = chunky_rope(text);
        assert!(
            rope.chunks().count() > 2,
            "test rope must span several chunks"
        );
        rope
    }

    /// Covers combining marks, ZWJ emoji, regional indicators, CRLF, wide CJK and tabs.
    const SAMPLE: &str = "a\u{301}b 한글 👨\u{200d}👩\u{200d}👧 🇰🇷🇯🇵\r\ntab\tx\n";

    fn boundaries(text: &str) -> Vec<usize> {
        let mut boundaries = vec![0];
        let mut chars = 0;
        for grapheme in text.graphemes(true) {
            chars += grapheme.chars().count();
            boundaries.push(chars);
        }
        boundaries
    }

    fn check_all_positions(slice: RopeSlice, text: &str) {
        let len = slice.len_chars();
        let expected = boundaries(text);
        assert_eq!(len, text.chars().count());
        for index in 0..=len {
            let next = expected.iter().copied().find(|&b| b > index).unwrap_or(len);
            let prev = expected
                .iter()
                .rev()
                .copied()
                .find(|&b| b < index)
                .unwrap_or(0);
            let ceil = expected
                .iter()
                .copied()
                .find(|&b| b >= index)
                .unwrap_or(len);
            assert_eq!(
                next_grapheme_boundary(slice, index),
                next,
                "next at {index}"
            );
            assert_eq!(
                prev_grapheme_boundary(slice, index),
                prev,
                "prev at {index}"
            );
            assert_eq!(
                ceil_grapheme_boundary(slice, index),
                ceil,
                "ceil at {index}"
            );
            assert_eq!(
                ceil_grapheme_boundary(slice, index) == index,
                expected.contains(&index),
                "boundary at {index}"
            );
        }
    }

    #[test]
    fn graphemes_and_boundaries_match_unicode_segmentation_across_chunks() {
        let text = SAMPLE.repeat(100);
        let rope = long_rope(&text);
        let actual: Vec<String> = graphemes(rope.slice(..))
            .map(|grapheme| grapheme.text.into_owned())
            .collect();
        let reference: Vec<&str> = text.graphemes(true).collect();
        assert_eq!(actual, reference);
        check_all_positions(rope.slice(..), &text);
    }

    #[test]
    fn boundaries_inside_a_subslice_are_relative_to_that_slice() {
        let text = SAMPLE.repeat(100);
        let rope = long_rope(&text);
        let sub: String = text
            .chars()
            .skip(5)
            .take(text.chars().count() - 9)
            .collect();
        check_all_positions(rope.slice(5..rope.len_chars() - 4), &sub);
    }

    #[test]
    fn grapheme_iterator_reports_relative_char_and_byte_offsets() {
        let rope = chunky_rope("a\u{301}한\r\n");
        let spans: Vec<_> = graphemes(rope.slice(1..))
            .map(|grapheme| (grapheme.start, grapheme.byte, grapheme.chars))
            .collect();
        assert_eq!(spans, [(0, 0, 1), (1, 2, 1), (2, 5, 2)]);
    }

    #[test]
    fn specific_clusters_are_single_steps() {
        let rope = chunky_rope("a\u{301}\r\n👨\u{200d}👩x");
        let slice = rope.slice(..);
        assert_eq!(next_grapheme_boundary(slice, 0), 2);
        assert_eq!(next_grapheme_boundary(slice, 2), 4);
        assert_eq!(next_grapheme_boundary(slice, 3), 4);
        assert_eq!(prev_grapheme_boundary(slice, 4), 2);
        assert_eq!(prev_grapheme_boundary(slice, 5), 4);
        assert_eq!(prev_grapheme_boundary(slice, 2), 0);
        assert_eq!(next_grapheme_boundary(slice, 7), 8);
        assert_eq!(next_grapheme_boundary(slice, 8), 8);
        assert_eq!(prev_grapheme_boundary(slice, 0), 0);
        assert_eq!(ceil_grapheme_boundary(slice, 1), 2);
        assert_eq!(ceil_grapheme_boundary(slice, 4), 4);
    }

    #[test]
    fn line_content_len_strips_only_the_terminator() {
        let rope = Rope::from_str("a\r\nb\nc\r\r\nlone\r");
        let lens: Vec<_> = rope.lines().map(|line| line_content_len(line)).collect();
        assert_eq!(lens, [1, 1, 2, 5]);
        assert_eq!(line_content_end(&rope, 2), 7);
    }

    #[test]
    fn lone_cr_detection_scans_every_chunk() {
        let mut crlf = Rope::new();
        for _ in 0..500 {
            crlf.insert(crlf.len_chars(), "line\r\n");
        }
        assert!(crlf.chunks().count() > 2);
        assert!(!contains_lone_cr(&crlf));
        let mut lone_at_start = crlf.clone();
        lone_at_start.insert(0, "\r");
        assert!(contains_lone_cr(&lone_at_start));
        let mut lone_at_end = crlf.clone();
        lone_at_end.insert(lone_at_end.len_chars(), "\r");
        assert!(contains_lone_cr(&lone_at_end));
        assert!(contains_lone_cr(&Rope::from_str("a\rb")));
        assert!(!contains_lone_cr(&Rope::from_str("a\r\nb\r\n")));
    }

    #[test]
    fn word_helpers_use_their_own_rules() {
        let rope = Rope::from_str("foo_1 bar-baz");
        assert_eq!(word_range(&rope, 2), 0..5);
        assert_eq!(word_range(&rope, 5), 0..5);
        assert_eq!(word_range(&rope, 6), 6..9);
        assert_eq!(word_range(&rope, 9), 6..9);
        assert_eq!(word_range(&rope, 10), 10..13);
        // Double-click segments follow UAX #29: whitespace and punctuation are separate
        // segments, and an apostrophe between letters stays inside the word.
        assert_eq!(word_segment_at("foo_1 bar-baz", 1), 0..5);
        assert_eq!(word_segment_at("foo_1 bar-baz", 5), 5..6);
        assert_eq!(word_segment_at("foo_1 bar-baz", 9), 9..10);
        assert_eq!(word_segment_at("don't go", 2), 0..5);
        assert_eq!(word_segment_at("한글 abc", 1), 0..2);
        assert_eq!(word_segment_at("ab", 2), 2..2);
    }

    #[test]
    fn columns_expand_tabs_and_count_wide_graphemes() {
        // a, tab, Hangul syllable (width 2), e + combining acute (width 1), tab, b, BEL, x, LF
        let rope = chunky_rope("a\t한e\u{301}\tb\u{7}x\n");
        let slice = rope.slice(..);
        let content = slice.slice(..line_content_len(slice));
        assert_eq!(column_at(slice, 4, 2), 4);
        assert_eq!(column_at(slice, 4, 4), 7);
        assert_eq!(column_at(slice, 4, 6), 8);
        assert_eq!(column_at(slice, 4, 9), 11);
        assert_eq!(column_at(slice, 4, 20), 12);
        assert_eq!(offset_at_column(content, 4, 0), 0);
        assert_eq!(offset_at_column(content, 4, 5), 2);
        assert_eq!(offset_at_column(content, 4, 7), 5);
        assert_eq!(offset_at_column(content, 4, 100), 9);
        assert_eq!(display_width("a\t한", 4), 6);
    }

    #[test]
    fn word_motions_treat_punctuation_space_and_cjk_as_units() {
        // foo . bar  baz 한국어  (indexes: foo 0-2, . 3, bar 4-6, spaces 7-8, baz 9-11,
        // space 12, 한국어 13-15)
        let rope = Rope::from_str("foo.bar  baz 한국어");
        assert_eq!(word_right(&rope, 0), 3);
        assert_eq!(word_right(&rope, 3), 4);
        assert_eq!(word_right(&rope, 4), 9);
        assert_eq!(word_right(&rope, 9), 13);
        assert_eq!(word_right(&rope, 13), 16);
        assert_eq!(word_left(&rope, 16), 13);
        assert_eq!(word_left(&rope, 13), 9);
        assert_eq!(word_left(&rope, 9), 4);
        assert_eq!(word_left(&rope, 4), 3);
        assert_eq!(word_left(&rope, 3), 0);
    }

    #[test]
    fn subword_motions_split_camel_case_underscores_and_digits() {
        let camel = Rope::from_str("fooBarBaz");
        assert_eq!(subword_right(&camel, 0), 3);
        assert_eq!(subword_right(&camel, 3), 6);
        assert_eq!(subword_right(&camel, 6), 9);
        assert_eq!(subword_left(&camel, 9), 6);
        assert_eq!(subword_left(&camel, 6), 3);
        assert_eq!(subword_left(&camel, 3), 0);

        let snake = Rope::from_str("foo_bar");
        assert_eq!(subword_right(&snake, 0), 3);
        assert_eq!(subword_right(&snake, 3), 4);
        assert_eq!(subword_right(&snake, 4), 7);
        assert_eq!(subword_left(&snake, 7), 4);
        assert_eq!(subword_left(&snake, 4), 3);

        let acronym = Rope::from_str("HTTPServer");
        assert_eq!(subword_right(&acronym, 0), 4);
        assert_eq!(subword_right(&acronym, 4), 10);
        assert_eq!(subword_left(&acronym, 10), 4);
        assert_eq!(subword_left(&acronym, 4), 0);

        let digits = Rope::from_str("html5Doc");
        assert_eq!(subword_right(&digits, 0), 4);
        assert_eq!(subword_right(&digits, 4), 5);
        assert_eq!(subword_right(&digits, 5), 8);
    }

    #[test]
    fn line_breaks_are_classified_and_rewritten_in_one_place() {
        let mut kinds = Vec::new();
        each_line_break("a\r\nb\nc\rd\r".chars(), |kind| {
            kinds.push(kind);
            true
        });
        assert_eq!(
            kinds,
            [
                LineBreak::Crlf,
                LineBreak::Lf,
                LineBreak::LoneCr,
                LineBreak::LoneCr
            ]
        );
        assert_eq!(with_line_breaks("a\r\nb\rc\n", "\n"), "a\nb\nc\n");
        assert_eq!(with_line_breaks("a\nb", "\r\n"), "a\r\nb");
    }
}
