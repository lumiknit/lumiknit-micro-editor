use super::*;
use crate::buffer::{Buffer, Edit, Selection};

#[test]
fn tree_edit_uses_utf8_columns_and_lines_for_forward_and_inverse_changes() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("한abc\n후", Edit::Command, 0);
    buffer.set_selections(vec![Selection { anchor: 1, head: 4 }]);
    let change = buffer.type_text("é\n길", Edit::Command, 10).unwrap();
    let edit = input_edit(&change.before, &change.batches[0][0]);
    assert_eq!(
        (edit.start_byte, edit.old_end_byte, edit.new_end_byte),
        (3, 6, 9)
    );
    assert_eq!(edit.start_position, Point::new(0, 3));
    assert_eq!(edit.old_end_position, Point::new(0, 6));
    assert_eq!(edit.new_end_position, Point::new(1, 3));
    let inverse = buffer.history(false).unwrap();
    let edit = input_edit(&inverse.before, &inverse.batches[0][0]);
    assert_eq!(edit.old_end_position, Point::new(1, 3));
    assert_eq!(edit.new_end_position, Point::new(0, 6));
}

#[test]
fn char_index_matches_byte_to_char_across_chunks() {
    let source = "가a😀\né".repeat(3000);
    let text = Rope::from_str(&source);
    // Every char boundary, ascending, plus the end of the text.
    let bytes: Vec<usize> = source
        .char_indices()
        .map(|(byte, _)| byte)
        .chain(std::iter::once(source.len()))
        .collect();
    let mut index = CharIndex::new(&text);
    for byte in bytes {
        assert_eq!(index.char_at(byte), text.byte_to_char(byte), "byte {byte}");
    }
    let mut spans: Vec<Span> = vec![
        (4..9, TextStyle::default(), 0),
        (0..text.len_bytes(), TextStyle::default(), 0),
    ];
    convert_to_chars(&text, &mut spans);
    assert_eq!(spans[0].0, text.byte_to_char(4)..text.byte_to_char(9));
    assert_eq!(spans[1].0, 0..text.len_chars());
}

/// The Lua `function` keyword, with the installed grammar. Skipped when Lua is not
/// installed.
#[test]
fn lua_function_keyword_gets_the_keyword_function_style() {
    let store = crate::syntax::install::Store::new().unwrap();
    let Ok(Some(loaded)) = store.load("lua", None) else {
        eprintln!("skipped: the lua grammar is not installed");
        return;
    };
    let theme = Theme::with_overrides(toml::Table::new()).unwrap();
    let source = "local function f() end\nfunction g() end\n\
        local M = {}\nfunction M.setup(opts)\n  local function helper(x)\n    return x\n  end\nend\n\
        M.run = function() end\n";
    let text = Rope::from_str(source);
    let mut syntax = Syntax::new(loaded, &text, 0, &theme).unwrap();
    let highlights = syntax.highlights(&text, 0..text.len_lines()).unwrap();
    let style_at = |index: usize| {
        highlights
            .iter()
            .find(|highlight| highlight.range.contains(&index))
            .map(|highlight| highlight.style)
    };
    let keyword = theme.style("keyword.function");
    assert!(keyword.is_some());
    // Every `function` word in the source, as char ranges.
    let mut checked = 0;
    for (byte, _) in source.match_indices("function") {
        let start = text.byte_to_char(byte);
        for index in start..start + "function".len() {
            let style = style_at(index);
            assert!(style == keyword, "char {index} has style {style:?}");
        }
        checked += 1;
    }
    assert_eq!(checked, 5);
}

#[test]
fn fragment_cache_matches_text_and_evicts_oldest() {
    let mut cache = FragmentCache::<u32>::default();
    let a = Rope::from_str("a");
    let b = Rope::from_str("b");
    let c = Rope::from_str("c");
    cache.insert("a".to_owned(), 10);
    cache.insert("b".to_owned(), 20);
    assert_eq!(cache.get(a.slice(..)), Some(10));
    assert_eq!(cache.get(c.slice(..)), None);
    assert_eq!(cache.take(b.slice(..)).map(|(_, value)| value), Some(20));
    assert_eq!(cache.get(b.slice(..)), None);

    // Eviction drops the oldest entries first.
    let mut cache = FragmentCache::<usize>::default();
    for index in 0..100 {
        cache.insert(index.to_string(), index);
    }
    cache.evict_to(64);
    for index in 0..100 {
        let text = Rope::from_str(&index.to_string());
        assert_eq!(
            cache.get(text.slice(..)).is_some(),
            index >= 36,
            "entry {index}"
        );
    }
}

#[test]
fn retain_bands_keeps_before_drops_overlapping_and_shifts_after() {
    let band = |lines: Range<usize>, chars: Range<usize>| -> Band {
        let style = TextStyle::default();
        (
            lines,
            Rc::from(vec![Highlight {
                range: chars,
                style,
            }]),
        )
    };
    let mut cached: VecDeque<Band> = VecDeque::from(vec![
        band(0..10, 0..5),
        band(10..20, 20..30),
        band(40..50, 100..110),
        band(60..70, 200..210),
    ]);
    let invalidation = Invalidation {
        prefix_end: 15,
        suffix_start: 45,
        line_delta: 2,
        char_delta: 5,
    };
    retain_bands(&mut cached, &invalidation);
    // Each band holds one highlight, so compare its line and char ranges.
    let summary: Vec<_> = cached
        .iter()
        .map(|(lines, highlights)| {
            assert_eq!(highlights.len(), 1);
            (lines.clone(), highlights[0].range.clone())
        })
        .collect();
    assert_eq!(summary, [(0..10, 0..5), (62..72, 205..215)]);
}

/// Per-char styles of `range`, so bands of different extent can be compared.
fn styles_in(highlights: &[Highlight], range: Range<usize>) -> Vec<Option<TextStyle>> {
    range
        .map(|index| {
            highlights
                .iter()
                .find(|highlight| highlight.range.contains(&index))
                .map(|highlight| highlight.style)
        })
        .collect()
}

/// Edits far from the requested bands must leave their cached highlights equal to a
/// fresh parse, both for bands before the edit and for bands after it.
#[test]
fn edited_cache_matches_a_fresh_highlight() {
    let store = crate::syntax::install::Store::new().unwrap();
    let Ok(Some(loaded)) = store.load("lua", None) else {
        eprintln!("skipped: the lua grammar is not installed");
        return;
    };
    let theme = Theme::with_overrides(toml::Table::new()).unwrap();
    let source = "local function f(x)\n  return x\nend\n\n".repeat(150);
    let mut buffer = Buffer::from_input(&source);
    let mut syntax = Syntax::new(loaded, buffer.text(), buffer.version(), &theme).unwrap();
    // Bands 0..105 and 350..555 are cached. The edit adds one line at line 200, so the
    // lower band moves to 351..556 and the upper band is unchanged.
    syntax.highlights(buffer.text(), 0..5).unwrap();
    syntax.highlights(buffer.text(), 450..455).unwrap();

    let start = buffer.text().line_to_char(200);
    buffer.set_selections(vec![Selection::cursor(start)]);
    let change = buffer.type_text("local a = 1\n", Edit::Command, 0).unwrap();
    syntax.update(&change, buffer.text());

    let text = buffer.text();
    let loaded = store.load("lua", None).unwrap().unwrap();
    let mut fresh = Syntax::new(loaded, text, buffer.version(), &theme).unwrap();
    // 350..352 starts just before the moved band, so a band kept at its old position would
    // be wrong there.
    for lines in [0..5, 350..352, 450..455] {
        let range = text.line_to_char(lines.start)..text.line_to_char(lines.end);
        let cached = syntax.highlights(text, lines.clone()).unwrap();
        let expected = fresh.highlights(text, lines).unwrap();
        let styles = styles_in(&expected, range.clone());
        assert!(
            styles.iter().any(Option::is_some),
            "no styled text to compare"
        );
        assert!(
            styles_in(&cached, range.clone()) == styles,
            "cached highlights differ from a fresh parse"
        );
    }
}

/// Typing the Lua sample one character at a time updates the tree incrementally. The
/// keyword must keep its style after that, as it does when the text is parsed at once.
#[test]
fn lua_function_keyword_survives_typing_one_character_at_a_time() {
    let store = crate::syntax::install::Store::new().unwrap();
    let Ok(Some(loaded)) = store.load("lua", None) else {
        eprintln!("skipped: the lua grammar is not installed");
        return;
    };
    let theme = Theme::with_overrides(toml::Table::new()).unwrap();
    let source = "local function f() end\nfunction g() end\n";
    let mut buffer = Buffer::new(None).unwrap();
    let mut syntax = Syntax::new(loaded, buffer.text(), buffer.version(), &theme).unwrap();
    for ch in source.chars() {
        let change = buffer.type_text(&ch.to_string(), Edit::Command, 0).unwrap();
        syntax.update(&change, buffer.text());
    }
    let text = buffer.text();
    let highlights = syntax.highlights(text, 0..text.len_lines()).unwrap();
    let keyword = theme.style("keyword.function");
    for (byte, _) in source.match_indices("function") {
        let start = text.byte_to_char(byte);
        for index in start..start + "function".len() {
            let style = highlights
                .iter()
                .find(|highlight| highlight.range.contains(&index))
                .map(|highlight| highlight.style);
            assert!(style == keyword, "char {index} has style {style:?}");
        }
    }
}
