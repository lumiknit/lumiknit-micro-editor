use crate::buffer::{Buffer, Selection};
use regex::{Regex, RegexBuilder};
use std::ops::Range;

struct Scope {
    offset: usize,
    text: String,
}

impl Scope {
    fn new(buffer: &Buffer, range: Range<usize>) -> Self {
        Self {
            offset: buffer.text().char_to_byte(range.start),
            text: buffer.text().slice(range).to_string(),
        }
    }

    fn range(&self, buffer: &Buffer, start: usize, end: usize) -> Range<usize> {
        buffer.text().byte_to_char(self.offset + start)
            ..buffer.text().byte_to_char(self.offset + end)
    }
}

fn selection_ranges(buffer: &Buffer) -> Vec<Range<usize>> {
    let mut ranges: Vec<_> = buffer
        .selections()
        .iter()
        .map(|selection| selection.range())
        .filter(|range| !range.is_empty())
        .collect();
    ranges.sort_unstable_by_key(|range| range.start);
    ranges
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

pub struct Search {
    pub input: String,
    pub error: Option<String>,
    scopes: Vec<Scope>,
    matches: Vec<SearchMatch>,
    current: Option<usize>,
    picked: usize,
    last_picked: Option<usize>,
}

struct SearchMatch {
    range: Range<usize>,
    picked: bool,
}

#[derive(Clone, Copy)]
pub enum MatchStyle {
    Preview,
    Picked,
    Current,
}

impl Search {
    pub fn new(buffer: &Buffer) -> Self {
        let mut ranges = selection_ranges(buffer);
        if ranges.is_empty() {
            ranges.push(0..buffer.text().len_chars());
        }
        Self {
            input: String::new(),
            error: None,
            scopes: ranges
                .into_iter()
                .map(|range| Scope::new(buffer, range))
                .collect(),
            matches: Vec::new(),
            current: None,
            picked: 0,
            last_picked: None,
        }
    }

    pub fn refresh(&mut self, buffer: &Buffer) {
        self.matches.clear();
        self.current = None;
        self.picked = 0;
        self.last_picked = None;
        self.error = None;
        if self.input.is_empty() {
            return;
        }
        let regex = match regex(&self.input) {
            Ok(regex) => regex,
            Err(error) => {
                self.error = Some(error);
                return;
            }
        };
        for scope in &self.scopes {
            for found in regex.find_iter(&scope.text) {
                let range = scope.range(buffer, found.start(), found.end());
                if self.matches.last().is_none_or(|last| last.range != range) {
                    self.matches.push(SearchMatch {
                        range,
                        picked: false,
                    });
                }
            }
        }
        if !self.matches.is_empty() {
            let head = buffer.selections()[0].head;
            let next = self
                .matches
                .partition_point(|found| found.range.start < head && !found.range.contains(&head));
            self.current = Some(next % self.matches.len());
        }
    }

    pub fn advance(&mut self, pick: bool) {
        if let Some(index) = self.current {
            if pick {
                self.matches[index].picked = true;
                self.picked += 1;
                self.last_picked = Some(index);
            }
            self.current = (index + 1..self.matches.len())
                .chain(0..=index)
                .find(|&index| !self.matches[index].picked);
        }
    }

    pub fn pick_all(&mut self) {
        self.last_picked = self.current.or(self.last_picked);
        self.current = None;
        self.picked = self.matches.len();
        for found in &mut self.matches {
            found.picked = true;
        }
    }

    pub fn focus(&self) -> Option<usize> {
        self.current
            .or(self.last_picked)
            .map(|index| self.matches[index].range.start)
    }

    pub fn counts(&self) -> (usize, usize) {
        (self.picked, self.matches.len())
    }

    pub fn style_at(&self, start: usize, end: usize) -> Option<MatchStyle> {
        let first = self.matches.partition_point(|found| {
            found.range.end < start || (found.range.end == start && !found.range.is_empty())
        });
        let mut style = None;
        for (index, found) in self.matches.iter().enumerate().skip(first) {
            if found.range.start >= end {
                break;
            }
            if self.current == Some(index) {
                return Some(MatchStyle::Current);
            }
            if found.picked {
                style = Some(MatchStyle::Picked);
            } else if style.is_none() {
                style = Some(MatchStyle::Preview);
            }
        }
        style
    }

    pub fn into_selections(self) -> Vec<Selection> {
        let first = self.last_picked;
        first
            .into_iter()
            .chain((0..self.matches.len()).filter(|&index| Some(index) != first))
            .filter_map(|index| {
                let found = &self.matches[index];
                found.picked.then_some(Selection {
                    anchor: found.range.start,
                    head: found.range.end,
                })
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
    let pattern = field(&mut chars, delimiter, true).ok_or(usage)?;
    let replacement = field(&mut chars, delimiter, false).ok_or(usage)?;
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
        selection_ranges(buffer)
    };
    if ranges.is_empty() {
        let range = if whole {
            0..text.len_chars()
        } else {
            let line = text.char_to_line(buffer.selections()[0].head);
            let start = text.line_to_char(line);
            let slice = text.line(line);
            let mut end = start + slice.len_chars();
            while end > start && matches!(text.char(end - 1), '\r' | '\n') {
                end -= 1;
            }
            start..end
        };
        ranges.push(range);
    }
    let mut edits = Vec::new();
    let mut previous_range = None;
    let mut previous_line = None;
    for range in ranges {
        let scope = Scope::new(buffer, range);
        for captures in regex.captures_iter(&scope.text) {
            let found = captures.get(0).expect("the regex matched");
            let range = scope.range(buffer, found.start(), found.end());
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

fn field(chars: &mut std::str::Chars<'_>, delimiter: char, pattern: bool) -> Option<String> {
    let mut value = String::new();
    while let Some(ch) = chars.next() {
        if ch == delimiter {
            return Some(value);
        }
        if ch != '\\' {
            value.push(ch);
            continue;
        }
        let escaped = chars.next()?;
        if escaped == delimiter {
            if pattern {
                value.push_str(&regex::escape(&delimiter.to_string()));
            } else {
                value.push(escaped);
            }
        } else {
            value.push(ch);
            value.push(escaped);
        }
    }
    (!pattern).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Edit;

    #[test]
    fn search_picks_inside_fixed_unicode_ranges_and_clears_on_invalid_input() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("가a 나b 다c", Edit::Command, 10);
        buffer.set_selections(vec![
            Selection { anchor: 0, head: 2 },
            Selection { anchor: 6, head: 8 },
        ]);
        let mut search = Search::new(&buffer);
        search.input = "(?m)^.".into();
        search.refresh(&buffer);
        assert_eq!(search.counts(), (0, 2));
        assert_eq!(search.focus(), Some(6));
        search.advance(false);
        search.advance(true);
        assert_eq!(search.counts(), (1, 2));
        search.input.push('[');
        search.refresh(&buffer);
        assert!(search.error.is_some());
        assert_eq!(search.counts(), (0, 0));
        search.input = "$".into();
        search.refresh(&buffer);
        search.pick_all();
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
}
