use super::*;
use crate::buffer::Edit;

#[test]
fn search_cycles_inside_fixed_unicode_ranges_and_clears_on_invalid_input() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("가a 나b 다c", Edit::Command, 10);
    buffer.set_selections(vec![
        Selection { anchor: 0, head: 2 },
        Selection { anchor: 6, head: 8 },
    ]);
    let mut search = Search::new(&buffer);
    search.input = "(?m)^.".into();
    search.refresh(&buffer);
    assert_eq!(search.counts(), (2, 2));
    assert_eq!(search.focus(), Some(6));
    search.advance(false);
    assert_eq!(search.focus(), Some(0));
    search.advance(true);
    assert_eq!(search.focus(), Some(6));
    search.input.insert("[");
    search.refresh(&buffer);
    assert!(search.error.is_some());
    assert_eq!(search.counts(), (0, 0));
    search.input = "$".into();
    search.refresh(&buffer);
    let mut positions: Vec<_> = search
        .into_selections()
        .into_iter()
        .map(|selection| {
            assert!(selection.range().is_empty());
            selection.head
        })
        .collect();
    positions.sort_unstable();
    assert_eq!(positions, [2, 8]);
}

#[test]
fn capture_replacements_are_one_undo_and_respect_scope_and_flags() {
    let mut buffer = Buffer::new(None).unwrap();
    let original = "가/a 가/b\n가/c 가/d\n";
    buffer.type_text(original, Edit::Command, 10);
    buffer.set_selections(vec![Selection {
        anchor: 8,
        head: 15,
    }]);
    let scoped = replacements(&buffer, r"s/가\/([a-z])/$1/").unwrap();
    assert_eq!(scoped, vec![(8..11, "c".into())]);
    assert_eq!(replacements(&buffer, r":s/가\/([a-z])/$1").unwrap(), scoped);
    let all = replacements(&buffer, r"%s/가\/([a-z])/<$1>/g").unwrap();
    assert_eq!(all.len(), 4);
    buffer.replace_matches(all, 10).unwrap();
    assert_eq!(buffer.text().to_string(), "<a> <b>\n<c> <d>\n");
    buffer.history(false).unwrap();
    assert_eq!(buffer.text().to_string(), original);
    assert_eq!(buffer.selections()[0].range(), 8..15);
}

#[test]
fn search_survives_buffer_changes_after_creation() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("a a a", Edit::Command, 10);
    buffer.set_selections(vec![Selection::cursor(0)]);
    let mut search = Search::new(&buffer);
    search.input = "a".into();
    search.refresh(&buffer);
    assert_eq!(search.counts(), (1, 3));
    buffer.set_selections(vec![Selection { anchor: 0, head: 5 }]);
    buffer.type_text("", Edit::Command, 10);
    assert_eq!(buffer.text().to_string(), "");
    search.refresh(&buffer);
    assert_eq!(search.counts(), (0, 0));
}

#[test]
fn replacement_escapes_are_decoded_and_literal_dollar_is_kept() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("a", Edit::Command, 10);
    let edits = replacements(&buffer, r"s/a/\t\x41\u{1F600}\x241\\/").unwrap();
    assert_eq!(edits, vec![(0..1, "\tA\u{1F600}$1\\".into())]);
    let escaped_delimiter = replacements(&buffer, r"s/a/x\/y/").unwrap();
    assert_eq!(escaped_delimiter, vec![(0..1, "x/y".into())]);
    let dollar = replacements(&buffer, r"s/a/\x24{1}/").unwrap();
    assert_eq!(dollar, vec![(0..1, "${1}".into())]);
    let escaped_dollar = replacements(&buffer, r"s/a/\$1\$\$/").unwrap();
    assert_eq!(escaped_dollar, vec![(0..1, "$1$$".into())]);
}

#[test]
fn unknown_or_invalid_replacement_escapes_are_errors() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("a", Edit::Command, 10);
    let error = replacements(&buffer, r"s/a/\q/").unwrap_err();
    assert_eq!(error, "Unknown escape \\q");
    assert!(replacements(&buffer, r"s/a/\x4/").is_err());
    assert!(replacements(&buffer, r"s/a/\u{D800}/").is_err());
    assert!(replacements(&buffer, r"s/a/b\").is_err());
}

#[test]
fn marks_survive_moves_and_escape_selects_them() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("a b a c a", Edit::Command, 10);
    let mut search = Search::new(&buffer);
    search.input = "a".into();
    search.refresh(&buffer);
    assert_eq!(search.counts(), (1, 3));
    // With no marks, Esc selects the current match.
    assert_eq!(
        search.escape_selections(),
        [Selection { anchor: 0, head: 1 }]
    );
    search.mark_current();
    search.mark_current();
    assert_eq!(search.marked_count(), 2);
    assert_eq!(search.counts(), (3, 3));
    // Marked matches are selected in text order.
    assert_eq!(
        search.escape_selections(),
        [
            Selection { anchor: 0, head: 1 },
            Selection { anchor: 4, head: 5 }
        ]
    );
    // A marked match stays marked while the query still finds it.
    search.input.insert("c");
    search.refresh(&buffer);
    assert_eq!(search.marked_count(), 0);
}

#[test]
fn matches_are_capped_and_the_total_says_so() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text(&"x".repeat(MAX_MATCHES + 5), Edit::Command, 10);
    let mut search = Search::new(&buffer);
    search.input = "x".into();
    search.refresh(&buffer);
    assert_eq!(search.counts().1, MAX_MATCHES);
    assert_eq!(search.total_label(), format!("{MAX_MATCHES}+"));
}

/// A search for the same scopes and input, refreshed from scratch.
fn fresh_search(search: &Search, buffer: &Buffer) -> Search {
    let mut fresh = Search::new(buffer);
    fresh.scopes = search.scopes.clone();
    fresh.input = search.input.text().into();
    fresh.refresh(buffer);
    fresh
}

fn find(buffer: &Buffer, needle: &str) -> usize {
    let text = buffer.text().to_string();
    let byte = text.find(needle).expect("the needle is in the text");
    text[..byte].chars().count()
}

/// Replaces `range` and checks that the incremental matches equal a full scan.
fn apply_edit(buffer: &mut Buffer, search: &mut Search, range: Range<usize>, text: &str) {
    buffer.set_selections(vec![Selection {
        anchor: range.start,
        head: range.end,
    }]);
    let change = buffer
        .type_text(text, Edit::Command, 10)
        .expect("the edit changes the text");
    search.apply_change(&change, buffer);
    let fresh = fresh_search(search, buffer);
    assert_eq!(
        search.matches, fresh.matches,
        "after editing {range:?} to {text:?}"
    );
    assert_eq!(search.current, fresh.current);
}

#[test]
fn edits_before_inside_and_after_matches_update_the_matches() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("ab xab\nab\nb ab\nend", Edit::Command, 10);
    buffer.set_selections(vec![Selection::cursor(0)]);
    let mut search = Search::new(&buffer);
    search.input = "ab".into();
    search.refresh(&buffer);
    assert_eq!(search.counts(), (1, 4));
    // Before the first match.
    apply_edit(&mut buffer, &mut search, 0..0, "z");
    assert_eq!(search.counts().1, 4);
    // Inside a match, which removes it.
    apply_edit(&mut buffer, &mut search, 2..2, "-");
    assert_eq!(search.counts().1, 3);
    // Right after a match, which keeps it.
    let at = find(&buffer, "xab") + 3;
    apply_edit(&mut buffer, &mut search, at..at, "c");
    assert_eq!(search.counts().1, 3);
    // Deleting a whole match.
    let at = find(&buffer, "ab\n");
    apply_edit(&mut buffer, &mut search, at..at + 2, "");
    assert_eq!(search.counts().1, 2);
    // Joining two lines, then making a match across the new join.
    let at = find(&buffer, "\nb");
    apply_edit(&mut buffer, &mut search, at..at + 1, "");
    let at = find(&buffer, "end");
    apply_edit(&mut buffer, &mut search, at..at, "ab");
    assert_eq!(search.counts().1, 3);
}

#[test]
fn word_boundary_matches_see_their_neighbours() {
    let mut buffer = Buffer::new(None).unwrap();
    buffer.type_text("foo bar\nfoo", Edit::Command, 10);
    buffer.set_selections(vec![Selection::cursor(0)]);
    let mut search = Search::new(&buffer);
    search.input = r"\bfoo\b".into();
    search.refresh(&buffer);
    assert_eq!(search.counts().1, 2);
    // A letter before the word takes away its boundary.
    apply_edit(&mut buffer, &mut search, 0..0, "x");
    assert_eq!(search.counts().1, 1);
    // A letter after the second word takes away its boundary too.
    let at = find(&buffer, "\nfoo") + 4;
    apply_edit(&mut buffer, &mut search, at..at, "s");
    assert_eq!(search.counts().1, 0);
}

#[test]
fn line_local_patterns_are_recognized() {
    for pattern in ["ab", r"\bab\b", "(?m)^a$", r"\d+\.\w"] {
        assert!(is_line_local(pattern), "{pattern}");
    }
    for pattern in [
        "^a",
        "a.",
        r"\s",
        r"[^a]",
        "a\nb",
        "[[:space:]]",
        r"a\n",
        r"\p{L}",
    ] {
        assert!(!is_line_local(pattern), "{pattern}");
    }
}

#[test]
fn random_edits_match_a_full_rescan() {
    let patterns = [
        "ab", "a", "b+", r"\bab\b", "(?m)^a", "(?m)b$", "(?m)^$", "x*", r"a\nb", r"[^a]",
        r"\s", "a|ab",
    ];
    let alphabet = ['a', 'b', ' ', '\n'];
    let mut rng = Lcg(7);
    for pattern in patterns {
        for scoped in [false, true] {
            let mut buffer = Buffer::new(None).unwrap();
            let initial: String = (0..200)
                .map(|_| alphabet[rng.next(alphabet.len())])
                .collect();
            buffer.type_text(&initial, Edit::Command, 10);
            let selections = if scoped {
                vec![
                    Selection {
                        anchor: 10,
                        head: 60,
                    },
                    Selection {
                        anchor: 80,
                        head: 150,
                    },
                ]
            } else {
                vec![Selection::cursor(0)]
            };
            buffer.set_selections(selections);
            let mut search = Search::new(&buffer);
            search.input = pattern.into();
            search.refresh(&buffer);
            for _ in 0..300 {
                let len = buffer.text().len_chars();
                let start = rng.next(len + 1);
                let end = (start + rng.next(4)).min(len);
                let text: String = (0..rng.next(4))
                    .map(|_| alphabet[rng.next(alphabet.len())])
                    .collect();
                buffer.set_selections(vec![Selection {
                    anchor: start,
                    head: end,
                }]);
                let Some(change) = buffer.type_text(&text, Edit::Command, 10) else {
                    continue;
                };
                search.apply_change(&change, &buffer);
                let fresh = fresh_search(&search, &buffer);
                assert_eq!(
                    search.matches, fresh.matches,
                    "pattern {pattern:?}, scoped {scoped}"
                );
                assert_eq!(
                    search.current, fresh.current,
                    "pattern {pattern:?}, scoped {scoped}"
                );
            }
        }
    }
}

/// A small deterministic generator for the randomized test.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % bound
    }
}
