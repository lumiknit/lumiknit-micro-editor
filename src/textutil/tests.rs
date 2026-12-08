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
fn parse_line_range_takes_dash_and_dotdot() {
    assert_eq!(parse_line_range("main.go:12-34"), Some(("main.go", 12, 34)));
    assert_eq!(
        parse_line_range("main.go:12..34"),
        Some(("main.go", 12, 34))
    );
    assert_eq!(parse_line_range("main.go:5..5:"), Some(("main.go", 5, 5)));
    assert_eq!(parse_line_range(":3-4"), Some(("", 3, 4)));
    assert_eq!(parse_line_range("main.go:34-12"), None);
    assert_eq!(parse_line_range("main.go:0-3"), None);
    assert_eq!(parse_line_range("main.go:3-"), None);
    assert_eq!(parse_line_range("main.go:12"), None);
    assert_eq!(parse_line_range("a-b.go"), None);
    assert_eq!(parse_line_range("C:1-2"), None);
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
