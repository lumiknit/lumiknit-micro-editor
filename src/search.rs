use crate::buffer::{Buffer, Selection};
use crate::edit::{ChangeSet, TextEdit};
use crate::popup::LineInput;
use crate::textutil::line_content_end;
use regex::{Regex, RegexBuilder};
use std::{ops::Range, str::Chars};

/// Converts byte offsets inside `text` (a copy of the chars starting at `start`) into
/// absolute char offsets. Offsets must be requested in ascending order.
struct CharMap<'a> {
    text: &'a str,
    start: usize,
    byte: usize,
    chars: usize,
}

impl<'a> CharMap<'a> {
    fn new(text: &'a str, start: usize) -> Self {
        Self {
            text,
            start,
            byte: 0,
            chars: 0,
        }
    }

    fn index(&mut self, byte: usize) -> usize {
        if byte > self.byte {
            self.chars += self.text[self.byte..byte].chars().count();
            self.byte = byte;
        }
        self.start + self.chars
    }

    fn range(&mut self, found: Range<usize>) -> Range<usize> {
        let start = self.index(found.start);
        start..self.index(found.end)
    }
}

fn regex(pattern: &str) -> Result<Regex, String> {
    RegexBuilder::new(pattern)
        .crlf(true)
        .build()
        .map_err(|error| {
            error
                .to_string()
                .lines()
                .last()
                .unwrap_or("Invalid regex")
                .to_owned()
        })
}

/// The regex that `Search::matches` came from (its `as_str` is the pattern) and the buffer
/// version they were found at, so that edits can update them.
struct Cache {
    regex: Regex,
    version: usize,
}

/// Whether every match of `pattern` stays within one line, so that rescanning whole lines
/// finds the same matches as scanning the whole scope. This is conservative: anything that
/// may match a line break, or whose `^` and `$` look past the line, is not line-local.
fn is_line_local(pattern: &str) -> bool {
    // Only the multi-line flag makes `^` and `$` depend on the line alone.
    let multi_line = pattern.starts_with("(?m)") && pattern.matches("(?").count() == 1;
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        let local = match ch {
            '\\' => match chars.next() {
                Some('d' | 'w' | 'b' | 'B' | 't' | 'f') => true,
                Some(escaped) => escaped.is_ascii_punctuation(),
                None => false,
            },
            '[' => !matches!(chars.clone().next(), Some('^' | ':')),
            '.' => false,
            '^' | '$' => multi_line,
            _ => !ch.is_control(),
        };
        if !local {
            return false;
        }
    }
    true
}

pub struct Search {
    pub input: LineInput,
    pub error: Option<String>,
    /// The key that marks the current match, for the hint. Set by the app from the keymap.
    pub mark_key: String,
    /// Search scopes as absolute character ranges in the buffer.
    scopes: Vec<Range<usize>>,
    /// The regex and buffer version that `matches` were found with.
    cache: Option<Cache>,
    matches: Vec<Range<usize>>,
    /// Whether `matches` stops at [`MAX_MATCHES`] and more exist.
    truncated: bool,
    current: Option<usize>,
    /// Matches the user marked with the mark key, in the order they were marked. A mark
    /// survives a refresh only while its text still matches.
    marked: Vec<Range<usize>>,
}

/// Most matches kept. Searches with more show their count with a `+`.
pub const MAX_MATCHES: usize = 10_000;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchStyle {
    Preview,
    Marked,
    Current,
}

impl Search {
    pub fn new(buffer: &Buffer) -> Self {
        let mut ranges = Selection::ranges(buffer.selections());
        if ranges.is_empty() {
            ranges.push(0..buffer.text().len_chars());
        }
        Self {
            input: LineInput::default(),
            error: None,
            mark_key: "ctrl+d".into(),
            scopes: ranges,
            cache: None,
            matches: Vec::new(),
            truncated: false,
            current: None,
            marked: Vec::new(),
        }
    }

    pub fn apply_change(&mut self, change: &ChangeSet, buffer: &Buffer) {
        for scope in &mut self.scopes {
            *scope = if *scope == (0..change.before.len_chars()) {
                0..buffer.text().len_chars()
            } else {
                change.map_offset(scope.start)..change.map_offset(scope.end)
            };
        }
        self.marked.retain_mut(|range| {
            if let Some(mapped) = change.map_unchanged_range(range.clone()) {
                *range = mapped;
                true
            } else {
                false
            }
        });
        if !self.update_for_change(change, buffer) {
            self.refresh(buffer);
        }
    }

    /// Updates the matches for `change` by rescanning only the lines it touched. Matches on
    /// other lines keep their text, so they are only shifted. Returns false when the change
    /// needs a full refresh instead.
    fn update_for_change(&mut self, change: &ChangeSet, buffer: &Buffer) -> bool {
        let Some(cache) = &mut self.cache else {
            return false;
        };
        if cache.version != change.before_version
            || change.after_version != buffer.version()
            || cache.regex.as_str() != self.input.text()
            || self.truncated
            || !is_line_local(cache.regex.as_str())
            || self
                .scopes
                .windows(2)
                .any(|pair| pair[0].end > pair[1].start)
        {
            return false;
        }
        let regex = cache.regex.clone();
        let batches: Vec<_> = change
            .batches
            .iter()
            .filter(|batch| !batch.is_empty())
            .collect();
        let edits: &[TextEdit] = match batches.as_slice() {
            [] => &[],
            [batch] => &batch[..],
            _ => return false,
        };
        let before = &change.before;
        let before_len = before.len_chars();
        let text = buffer.text();
        let after_len = text.len_chars();
        let Some(span) = edits
            .iter()
            .map(|edit| edit.range.clone())
            .reduce(|a, b| a.start.min(b.start)..a.end.max(b.end))
        else {
            // The text did not change, so the matches stand.
            cache.version = buffer.version();
            self.finish(buffer);
            return true;
        };
        // Offsets after the edited lines keep their distance to the end of the text.
        let shift = |offset: usize| after_len - (before_len - offset);
        // The edited lines, in the old text. Their line breaks are not edited, so the same
        // lines in the new text run from `old_start` to `new_end`.
        let old_start = before.line_to_char(before.char_to_line(span.start));
        let old_end = line_content_end(before, before.char_to_line(span.end));
        let new_end = shift(old_end);
        let mut updated = std::mem::take(&mut self.matches);
        // Matches start on a line, so they are kept or replaced as a whole.
        let first = updated.partition_point(|found| found.start < old_start);
        let rest = updated.partition_point(|found| found.start <= old_end);
        let tail: Vec<Range<usize>> = updated[rest..]
            .iter()
            .map(|found| shift(found.start)..shift(found.end))
            .collect();
        updated.truncate(first);
        let window = old_start..new_end;
        for scope in &self.scopes {
            if scope.start > window.end || scope.end < window.start {
                continue;
            }
            let scoped_range = scope.start.max(window.start)..scope.end.min(window.end);
            let scoped = text.slice(scoped_range.clone()).to_string();
            let mut map = CharMap::new(&scoped, scoped_range.start);
            for found in regex.find_iter(&scoped) {
                updated.push(map.range(found.range()));
            }
        }
        updated.extend(tail);
        updated.dedup();
        if updated.len() > MAX_MATCHES {
            return false;
        }
        self.matches = updated;
        cache.version = buffer.version();
        self.finish(buffer);
        true
    }

    pub fn refresh(&mut self, buffer: &Buffer) {
        self.matches.clear();
        self.truncated = false;
        self.cache = None;
        self.error = None;
        self.current = None;
        if self.input.is_empty() {
            self.marked.clear();
            return;
        }
        let regex = match regex(self.input.text()) {
            Ok(regex) => regex,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        let text = buffer.text();
        let len = text.len_chars();
        for scope in &mut self.scopes {
            scope.start = scope.start.min(len);
            scope.end = scope.end.min(len).max(scope.start);
        }
        'scopes: for scope in &self.scopes {
            let scoped = text.slice(scope.clone()).to_string();
            let mut map = CharMap::new(&scoped, scope.start);
            for found in regex.find_iter(&scoped) {
                let range = map.range(found.range());
                if self.matches.last() == Some(&range) {
                    continue;
                }
                if self.matches.len() == MAX_MATCHES {
                    self.truncated = true;
                    break 'scopes;
                }
                self.matches.push(range);
            }
        }
        self.cache = Some(Cache {
            regex,
            version: buffer.version(),
        });
        self.finish(buffer);
    }

    /// Drops marks that no longer match and points `current` at the first match from the
    /// cursor on.
    fn finish(&mut self, buffer: &Buffer) {
        self.current = None;
        let matches = &self.matches;
        self.marked.retain(|range| matches.contains(range));
        if !self.matches.is_empty() {
            let head = buffer
                .selections()
                .first()
                .map_or(0, |selection| selection.head);
            let next = self
                .matches
                .partition_point(|found| found.start < head && !found.contains(&head));
            self.current = Some(next % self.matches.len());
        }
    }

    pub fn advance(&mut self, backward: bool) {
        if let Some(index) = self.current {
            let length = self.matches.len();
            self.current = Some(if backward {
                index.checked_sub(1).unwrap_or(length - 1)
            } else {
                (index + 1) % length
            });
        }
    }

    pub fn focus(&self) -> Option<usize> {
        self.current.map(|index| self.matches[index].start)
    }

    pub fn counts(&self) -> (usize, usize) {
        (
            self.current.map_or(0, |index| index + 1),
            self.matches.len(),
        )
    }

    /// The match total as shown: the count, with a `+` when it stops at [`MAX_MATCHES`].
    pub fn total_label(&self) -> String {
        if self.truncated {
            format!("{}+", self.matches.len())
        } else {
            self.matches.len().to_string()
        }
    }

    /// How many matches are marked.
    pub fn marked_count(&self) -> usize {
        self.marked.len()
    }

    /// Marks the current match and moves on to the next one. Marking a match twice keeps one.
    pub fn mark_current(&mut self) {
        if let Some(index) = self.current {
            let found = self.matches[index].clone();
            if !self.marked.contains(&found) {
                self.marked.push(found);
            }
            self.advance(false);
        }
    }

    /// The selections that Esc leaves: the marked matches when there are any, else the
    /// current match. Empty when there is neither.
    pub fn escape_selections(&self) -> Vec<Selection> {
        let to_selection = |found: &Range<usize>| Selection {
            anchor: found.start,
            head: found.end,
        };
        if self.marked.is_empty() {
            self.current
                .map(|index| to_selection(&self.matches[index]))
                .into_iter()
                .collect()
        } else {
            let mut marked = self.marked.clone();
            marked.sort_by_key(|found| found.start);
            marked.iter().map(to_selection).collect()
        }
    }

    pub fn matches_in(
        &self,
        start: usize,
        end: usize,
    ) -> impl Iterator<Item = (Range<usize>, MatchStyle)> {
        let first = self.matches.partition_point(|found| {
            found.end < start || (found.end == start && !found.is_empty())
        });
        self.matches[first..]
            .iter()
            .enumerate()
            .take_while(move |(_, found)| found.start < end)
            .map(move |(index, found)| {
                let style = if self.current == Some(first + index) {
                    MatchStyle::Current
                } else if self.marked.contains(found) {
                    MatchStyle::Marked
                } else {
                    MatchStyle::Preview
                };
                // A zero-width match highlights the cell at its position.
                (found.start..found.end.max(found.start + 1), style)
            })
    }

    pub fn into_selections(self) -> Vec<Selection> {
        let first = self.current;
        first
            .into_iter()
            .chain((0..self.matches.len()).filter(|&index| Some(index) != first))
            .map(|index| {
                let found = &self.matches[index];
                Selection {
                    anchor: found.start,
                    head: found.end,
                }
            })
            .collect()
    }
}

pub fn replacements(buffer: &Buffer, input: &str) -> Result<Vec<(Range<usize>, String)>, String> {
    let usage = "Use s/pattern/replacement/[g] or %s/pattern/replacement/[g]";
    let input = input.trim_start();
    let input = input.strip_prefix(':').unwrap_or(input);
    let (whole, body) = if let Some(body) = input.strip_prefix("%s") {
        (true, body)
    } else {
        (false, input.strip_prefix('s').ok_or(usage)?)
    };
    let delimiter = body
        .chars()
        .next()
        .filter(|ch| ch.is_ascii_punctuation() && *ch != '\\')
        .ok_or(usage)?;
    let mut chars = body[delimiter.len_utf8()..].chars();
    let pattern = field(&mut chars, delimiter, true)?.ok_or(usage)?;
    let replacement = field(&mut chars, delimiter, false)?.ok_or(usage)?;
    let global = match chars.as_str().trim() {
        "" => false,
        "g" => true,
        _ => return Err(usage.into()),
    };
    let regex = regex(&pattern)?;
    let text = buffer.text();
    let mut ranges = if whole {
        Vec::new()
    } else {
        Selection::ranges(buffer.selections())
    };
    if ranges.is_empty() {
        let range = if whole {
            0..text.len_chars()
        } else {
            let line = text.char_to_line(buffer.selections()[0].head);
            text.line_to_char(line)..line_content_end(text, line)
        };
        ranges.push(range);
    }
    let mut edits = Vec::new();
    let mut previous_range = None;
    let mut previous_line = None;
    for range in ranges {
        let scope = text.slice(range.clone()).to_string();
        let mut map = CharMap::new(&scope, range.start);
        for captures in regex.captures_iter(&scope) {
            let Some(found) = captures.get(0) else {
                continue;
            };
            let range = map.range(found.range());
            if previous_range.as_ref() == Some(&range) {
                continue;
            }
            let line = text.char_to_line(range.start);
            if !global && previous_line == Some(line) {
                continue;
            }
            let mut value = String::new();
            captures.expand(&replacement, &mut value);
            previous_range = Some(range.clone());
            previous_line = Some(line);
            if value != found.as_str() {
                edits.push((range, value));
            }
        }
    }
    Ok(edits)
}

/// Reads one `s/pattern/replacement/` field.
///
/// Returns `Ok(None)` when the input ends before the closing delimiter, which is only
/// allowed for the replacement. For the replacement, escapes are decoded into a template
/// for `Captures::expand`: literal `$` becomes `$$`, while raw `$1` / `${name}` stay captures.
fn field(chars: &mut Chars<'_>, delimiter: char, pattern: bool) -> Result<Option<String>, String> {
    let mut value = String::new();
    while let Some(ch) = chars.next() {
        if ch == delimiter {
            return Ok(Some(value));
        }
        if ch != '\\' {
            value.push(ch);
            continue;
        }
        let escaped = chars.next().ok_or("Trailing backslash")?;
        if escaped == delimiter {
            if pattern {
                value.push_str(&regex::escape(&delimiter.to_string()));
            } else {
                push_literal(&mut value, escaped);
            }
        } else if pattern {
            // The regex crate interprets pattern escapes itself.
            value.push(ch);
            value.push(escaped);
        } else {
            decode_escape(chars, escaped, &mut value)?;
        }
    }
    Ok((!pattern).then_some(value))
}

/// Decodes a replacement escape whose backslash and `escaped` character were consumed.
fn decode_escape(chars: &mut Chars<'_>, escaped: char, value: &mut String) -> Result<(), String> {
    let decoded = match escaped {
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        '0' => '\0',
        '\\' => '\\',
        // A literal dollar sign, so `\$1` is the text "$1" rather than capture group 1.
        '$' => '$',
        'a' => '\x07',
        'e' => '\x1b',
        'f' => '\x0c',
        'v' => '\x0b',
        'x' => {
            let digits: String = chars.clone().take(2).collect();
            if digits.len() != 2 || !digits.chars().all(|ch| ch.is_ascii_hexdigit()) {
                return Err(format!("Invalid escape \\x{digits}"));
            }
            chars.next();
            chars.next();
            code_point(&digits)?
        }
        'u' => {
            if chars.next() != Some('{') {
                return Err("Invalid escape \\u, expected \\u{HHHH}".into());
            }
            let mut digits = String::new();
            loop {
                match chars.next() {
                    Some('}') => break,
                    Some(ch) if ch.is_ascii_hexdigit() && digits.len() < 6 => digits.push(ch),
                    _ => return Err(format!("Invalid escape \\u{{{digits}}}")),
                }
            }
            if digits.is_empty() {
                return Err("Invalid escape \\u{}".into());
            }
            code_point(&digits)?
        }
        _ => return Err(format!("Unknown escape \\{escaped}")),
    };
    push_literal(value, decoded);
    Ok(())
}

fn code_point(hex: &str) -> Result<char, String> {
    u32::from_str_radix(hex, 16)
        .ok()
        .and_then(char::from_u32)
        .ok_or_else(|| format!("Invalid code point {hex}"))
}

/// Appends `ch` so that `Captures::expand` reads it back literally.
fn push_literal(value: &mut String, ch: char) {
    if ch == '$' {
        value.push_str("$$");
    } else {
        value.push(ch);
    }
}

#[cfg(test)]
mod tests {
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
}
