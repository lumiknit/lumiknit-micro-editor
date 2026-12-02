use super::{
    config::injection_key,
    install::{LoadedGrammar, Store},
};
use crate::{
    edit::{ChangeSet, Replacement, TextEdit, apply_batch},
    theme::{TextStyle, Theme},
};
use ropey::{Rope, RopeSlice};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    ops::Range,
    rc::Rc,
};
use tree_sitter::{InputEdit, Node, Parser, Point, Query, QueryCursor, StreamingIterator, Tree};

#[derive(PartialEq, Eq)]
pub struct Highlight {
    pub range: Range<usize>,
    pub style: TextStyle,
}

/// Recently computed highlight bands. Edits keep the bands they do not touch.
const CACHE_ENTRIES: usize = 4;
/// Lines computed beyond each side of a request, so small scrolls hit the cache.
const MIN_MARGIN_LINES: usize = 100;
const PRIORITY_STRIDE: usize = 1_000_000;
/// Parsed injected fragments kept for each injected grammar.
const INJECTED_FRAGMENTS: usize = 64;

/// A computed highlight band: line range and highlights in char offsets.
type Band = (Range<usize>, Rc<[Highlight]>);

pub struct Syntax {
    tree: Option<Tree>,
    cached: VecDeque<Band>,
    version: usize,
    primary: HighlightParser,
    markdown_inline: Option<HighlightParser>,
    injections: Option<InjectionHighlighter>,
}

struct HighlightParser {
    parser: Parser,
    capture_styles: Vec<Option<TextStyle>>,
    /// Trees of fragments (markdown inline text, or injected code), keyed by their text.
    /// Survives edits, so unchanged fragments are not reparsed.
    fragments: FragmentCache<Tree>,
    loaded: LoadedGrammar,
}

/// Fragment trees with the text they were parsed from, oldest first. Lookups compare the
/// text itself, so a hit always belongs to the same text.
struct FragmentCache<T> {
    entries: VecDeque<(String, T)>,
}

impl<T> Default for FragmentCache<T> {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
        }
    }
}

impl<T: Clone> FragmentCache<T> {
    fn get(&self, text: RopeSlice<'_>) -> Option<T> {
        self.entries
            .iter()
            .find(|(source, _)| same_text(text, source))
            .map(|(_, tree)| tree.clone())
    }

    /// Removes and returns the entry for `text`.
    fn take(&mut self, text: RopeSlice<'_>) -> Option<(String, T)> {
        let index = self
            .entries
            .iter()
            .position(|(source, _)| same_text(text, source))?;
        self.entries.remove(index)
    }

    fn insert(&mut self, source: String, tree: T) {
        self.entries.push_back((source, tree));
    }

    /// Drops the oldest entries until at most `limit` remain.
    fn evict_to(&mut self, limit: usize) {
        while self.entries.len() > limit {
            self.entries.pop_front();
        }
    }
}

fn same_text(text: RopeSlice<'_>, source: &str) -> bool {
    text.len_bytes() == source.len() && text == source
}

type Span = (Range<usize>, TextStyle, usize);

struct InjectionHighlighter {
    store: Store,
    grammars: BTreeMap<String, String>,
    theme: Theme,
    parsers: HashMap<String, HighlightParser>,
}

impl HighlightParser {
    fn new(loaded: LoadedGrammar, theme: &Theme) -> Result<Self, String> {
        let parser = loaded.parser()?;
        let capture_styles = loaded.query.as_ref().map_or_else(Vec::new, |query| {
            query
                .capture_names()
                .iter()
                .map(|name| theme.style(name))
                .collect()
        });
        Ok(Self {
            parser,
            capture_styles,
            fragments: FragmentCache::default(),
            loaded,
        })
    }

    fn collect(
        &self,
        text: RopeSlice<'_>,
        tree: &Tree,
        visible: Range<usize>,
        offset: usize,
        priority: usize,
        spans: &mut Vec<Span>,
    ) {
        let Some(query) = &self.loaded.query else {
            return;
        };
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(visible.clone());
        let mut captures = cursor.captures(query, tree.root_node(), |node: Node| {
            text.byte_slice(node.byte_range())
                .chunks()
                .map(str::as_bytes)
        });
        while let Some((matched, index)) = captures.next() {
            let capture = matched.captures()[*index];
            let Some(style) = self.capture_styles[capture.index as usize] else {
                continue;
            };
            let start = capture.node.start_byte().max(visible.start);
            let end = capture.node.end_byte().min(visible.end);
            if start < end {
                spans.push((
                    offset + start..offset + end,
                    style,
                    priority + matched.pattern_index,
                ));
            }
        }
    }

    fn collect_markdown_inline(
        &mut self,
        text: &Rope,
        block: &Tree,
        visible: Range<usize>,
        spans: &mut Vec<Span>,
    ) {
        if self.loaded.query.is_none() {
            return;
        }
        // Fragments not visible in this pass are dropped with `previous`.
        let mut previous = std::mem::take(&mut self.fragments);
        let mut cursor = block.walk();
        'walk: loop {
            let node = cursor.node();
            let range = node.byte_range();
            if range.start < visible.end && visible.start < range.end {
                if is_markdown_fragment(node) {
                    let fragment = text.byte_slice(range.clone());
                    let entry = previous.take(fragment).or_else(|| {
                        parse(&mut self.parser, fragment, None)
                            .map(|tree| (fragment.to_string(), tree))
                    });
                    if let Some((source, tree)) = entry {
                        let local = visible.start.saturating_sub(range.start)
                            ..visible.end.min(range.end) - range.start;
                        self.collect(fragment, &tree, local, range.start, PRIORITY_STRIDE, spans);
                        self.fragments.insert(source, tree);
                    }
                } else if cursor.goto_first_child_for_byte(visible.start).is_some() {
                    continue;
                }
            }
            loop {
                if cursor.node().start_byte() < visible.end && cursor.goto_next_sibling() {
                    break;
                }
                if !cursor.goto_parent() {
                    break 'walk;
                }
            }
        }
    }
}

impl HighlightParser {
    fn parse_fragment(&mut self, fragment: RopeSlice<'_>) -> Option<Tree> {
        if let Some(tree) = self.fragments.get(fragment) {
            return Some(tree);
        }
        let tree = parse(&mut self.parser, fragment, None)?;
        self.fragments.insert(fragment.to_string(), tree.clone());
        self.fragments.evict_to(INJECTED_FRAGMENTS);
        Some(tree)
    }
}

impl InjectionHighlighter {
    fn collect(
        &mut self,
        query: &Query,
        fixed_languages: &[Option<&str>],
        text: &Rope,
        host_tree: &Tree,
        visible: Range<usize>,
        spans: &mut Vec<Span>,
    ) {
        let Some(content_capture) = query.capture_index_for_name("injection.content") else {
            return;
        };
        let language_capture = query.capture_index_for_name("injection.language");
        let mut cursor = QueryCursor::new();
        cursor.set_byte_range(visible.clone());
        let mut matches = cursor.matches(query, host_tree.root_node(), |node: Node| {
            text.byte_slice(node.byte_range())
                .chunks()
                .map(str::as_bytes)
        });
        let mut ranges = Vec::new();
        while let Some(matched) = matches.next() {
            let mut language = fixed_languages
                .get(matched.pattern_index)
                .and_then(|language| *language)
                .map(str::to_owned);
            let mut content = Vec::new();
            for capture in matched.captures() {
                if capture.index == content_capture {
                    content.push(capture.node.byte_range());
                } else if Some(capture.index) == language_capture {
                    language = Some(text.byte_slice(capture.node.byte_range()).to_string());
                }
            }
            let Some(language) = language else {
                continue;
            };
            let Some(grammar) = self.grammars.get(&injection_key(&language)) else {
                continue;
            };
            for range in content {
                if range.start < visible.end && visible.start < range.end {
                    ranges.push((grammar.as_str(), range));
                }
            }
        }

        // The store remembers failed loads, so a missing grammar is not looked up again.
        for (grammar, range) in ranges {
            if !self.parsers.contains_key(grammar) {
                let Some(parser) = self
                    .store
                    .load(grammar, None)
                    .ok()
                    .flatten()
                    .and_then(|loaded| HighlightParser::new(loaded, &self.theme).ok())
                else {
                    continue;
                };
                self.parsers.insert(grammar.to_owned(), parser);
            }
            let Some(parser) = self.parsers.get_mut(grammar) else {
                continue;
            };
            let fragment = text.byte_slice(range.clone());
            let Some(tree) = parser.parse_fragment(fragment) else {
                continue;
            };
            let local =
                visible.start.saturating_sub(range.start)..visible.end.min(range.end) - range.start;
            parser.collect(fragment, &tree, local, range.start, 0, spans);
        }
    }
}

impl Syntax {
    pub fn expand(&mut self, text: &Rope, range: Range<usize>) -> Option<Range<usize>> {
        let root = self.tree.as_ref()?.root_node();
        let start = text.char_to_byte(range.start);
        let end = text.char_to_byte(range.end);
        let probe = if !range.is_empty() {
            start..end
        } else if range.start < text.len_chars() {
            start..text.char_to_byte(range.start + 1)
        } else {
            text.char_to_byte(range.start.saturating_sub(1))..end
        };
        let node = root.named_descendant_for_byte_range(probe.start, probe.end)?;
        if let Some(inline) = &mut self.markdown_inline {
            let mut ancestor = Some(node);
            while let Some(fragment) = ancestor {
                if is_markdown_fragment(fragment) {
                    let offset = fragment.start_byte();
                    if let Some(tree) = parse(
                        &mut inline.parser,
                        text.byte_slice(fragment.byte_range()),
                        None,
                    ) && let Some(node) = tree
                        .root_node()
                        .named_descendant_for_byte_range(probe.start - offset, probe.end - offset)
                        && let Some(expanded) =
                            enclosing_node_range(node, start - offset..end - offset)
                    {
                        return Some(
                            text.byte_to_char(offset + expanded.start)
                                ..text.byte_to_char(offset + expanded.end),
                        );
                    }
                    break;
                }
                ancestor = fragment.parent();
            }
        }
        let expanded = enclosing_node_range(node, start..end)?;
        Some(text.byte_to_char(expanded.start)..text.byte_to_char(expanded.end))
    }

    pub fn is_code_at(&self, text: &Rope, position: usize) -> bool {
        let Some(tree) = &self.tree else {
            return true;
        };
        let start = text.char_to_byte(position);
        let end = text.char_to_byte(position + 1);
        let mut node = tree.root_node().descendant_for_byte_range(start, end);
        while let Some(ancestor) = node {
            let kind = ancestor.kind();
            if kind.contains("comment")
                || kind.ends_with("string_literal")
                || matches!(
                    kind,
                    "string" | "char_literal" | "rune_literal" | "string_content"
                )
            {
                return false;
            }
            node = ancestor.parent();
        }
        true
    }

    pub fn new(
        loaded: LoadedGrammar,
        text: &Rope,
        version: usize,
        theme: &Theme,
    ) -> Result<Self, String> {
        let mut primary = HighlightParser::new(loaded, theme)?;
        let tree = parse(&mut primary.parser, text.slice(..), None);
        Ok(Self {
            tree,
            cached: VecDeque::new(),
            version,
            primary,
            markdown_inline: None,
            injections: None,
        })
    }

    pub fn enable_injections(
        &mut self,
        store: Store,
        grammars: BTreeMap<String, String>,
        theme: &Theme,
    ) {
        if self.primary.loaded.injection_query.is_some() {
            self.cached.clear();
            self.injections = Some(InjectionHighlighter {
                store,
                grammars,
                theme: theme.clone(),
                parsers: HashMap::new(),
            });
        }
    }

    pub fn set_markdown_inline(
        &mut self,
        loaded: LoadedGrammar,
        theme: &Theme,
    ) -> Result<(), String> {
        self.markdown_inline = Some(HighlightParser::new(loaded, theme)?);
        self.cached.clear();
        Ok(())
    }

    pub fn update(&mut self, change: &ChangeSet, text: &Rope) {
        let mut old = self
            .tree
            .take()
            .filter(|_| self.version == change.before_version);
        // The smallest edited byte and the shortest unchanged tail. Both are taken in the
        // text before each batch. Every edit keeps the bytes before its start and the bytes
        // after its end, so these bounds hold for the whole change.
        let mut edited_start = usize::MAX;
        let mut edited_tail = usize::MAX;
        if let Some(tree) = &mut old {
            let mut before = change.before.clone();
            for (index, batch) in change.batches.iter().enumerate() {
                let before_len = before.len_bytes();
                for edit in batch.iter().rev() {
                    let input = input_edit(&before, edit);
                    edited_start = edited_start.min(input.start_byte);
                    edited_tail = edited_tail.min(before_len - input.old_end_byte);
                    tree.edit(&input);
                }
                if index + 1 < change.batches.len() {
                    apply_batch(&mut before, batch);
                }
            }
        }
        self.tree = parse(&mut self.primary.parser, text.slice(..), old.as_ref());
        match (&old, &self.tree) {
            (Some(old), Some(new)) => {
                let invalidation =
                    Invalidation::new(change, text, old, new, edited_start, edited_tail);
                retain_bands(&mut self.cached, &invalidation);
            }
            // Without the old tree there is no way to tell what changed.
            _ => self.cached.clear(),
        }
        self.version = change.after_version;
    }

    pub fn highlights(&mut self, text: &Rope, lines: Range<usize>) -> Option<Rc<[Highlight]>> {
        let tree = self.tree.as_ref()?;
        let line_count = text.len_lines();
        if lines.is_empty() || lines.start >= line_count {
            return None;
        }
        let lines = lines.start..lines.end.min(line_count);
        if let Some(index) = self
            .cached
            .iter()
            .position(|(range, _)| range.start <= lines.start && lines.end <= range.end)
        {
            let entry = self.cached.remove(index)?;
            let highlights = entry.1.clone();
            self.cached.push_front(entry);
            return Some(highlights);
        }
        // Compute a band around the request so nearby scrolls hit the cache.
        let margin = lines.len().max(MIN_MARGIN_LINES);
        let band = lines.start.saturating_sub(margin)..(lines.end + margin).min(line_count);
        let visible = text.line_to_byte(band.start)..text.line_to_byte(band.end);
        let mut spans = Vec::new();
        self.primary.collect(
            text.slice(..),
            tree,
            visible.clone(),
            0,
            2 * PRIORITY_STRIDE,
            &mut spans,
        );
        if let Some(inline) = &mut self.markdown_inline {
            inline.collect_markdown_inline(text, tree, visible.clone(), &mut spans);
        }
        if let (Some(query), Some(injections)) = (
            self.primary.loaded.injection_query.clone(),
            self.injections.as_mut(),
        ) {
            injections.collect(
                &query,
                self.primary.loaded.injection_languages,
                text,
                tree,
                visible,
                &mut spans,
            );
        }
        convert_to_chars(text, &mut spans);
        let highlights: Rc<[Highlight]> = Rc::from(resolve_overlaps(&spans));
        self.cached.push_front((band, highlights.clone()));
        self.cached.truncate(CACHE_ENTRIES);
        Some(highlights)
    }
}

/// Which cached bands survive an edit. Bands are in old line and char coordinates.
struct Invalidation {
    /// Bands ending at or before this line (in old and new coordinates alike) are unchanged.
    prefix_end: usize,
    /// Bands starting after this old line, as a signed value, are unchanged apart from
    /// the shift by `line_delta` and `char_delta`.
    suffix_start: isize,
    line_delta: isize,
    char_delta: isize,
}

impl Invalidation {
    fn new(
        change: &ChangeSet,
        text: &Rope,
        old: &Tree,
        new: &Tree,
        edited_start: usize,
        edited_tail: usize,
    ) -> Self {
        let old_len = change.before.len_bytes();
        let new_len = text.len_bytes();
        let start = edited_start.min(old_len).min(new_len);
        let tail = edited_tail.min(old_len - start).min(new_len - start);
        // Bytes before `dirty_start` and after `dirty_end` (in the new text) match the old text
        // and keep their syntax, apart from what tree-sitter reports as changed.
        let mut dirty_start = previous_sibling_start(new, start).min(start);
        let mut dirty_end = new_len - tail;
        for range in old.changed_ranges(new) {
            dirty_start = dirty_start.min(range.start_byte);
            dirty_end = dirty_end.max(range.end_byte);
        }
        let line_delta = text.len_lines() as isize - change.before.len_lines() as isize;
        let char_delta = text.len_chars() as isize - change.before.len_chars() as isize;
        // Lines starting after the unchanged tail (old) and after `dirty_end` (new) differ
        // only by `line_delta`, so both limits are compared in old coordinates.
        let tail_line = change.before.byte_to_line(old_len - tail) as isize;
        let dirty_end_line = text.byte_to_line(dirty_end) as isize;
        Self {
            prefix_end: text.byte_to_line(dirty_start),
            suffix_start: tail_line.max(dirty_end_line - line_delta),
            line_delta,
            char_delta,
        }
    }
}

/// Keeps the bands that `invalidation` leaves valid, shifting the ones after the edit.
/// Bands that overlap the edit are dropped.
fn retain_bands(cached: &mut VecDeque<Band>, invalidation: &Invalidation) {
    let shift_line = |line: usize| (line as isize + invalidation.line_delta) as usize;
    let shift_char = |offset: usize| (offset as isize + invalidation.char_delta) as usize;
    for (lines, highlights) in std::mem::take(cached) {
        if lines.end <= invalidation.prefix_end {
            cached.push_back((lines, highlights));
        } else if lines.start as isize > invalidation.suffix_start {
            let lines = shift_line(lines.start)..shift_line(lines.end);
            let highlights = if invalidation.char_delta == 0 {
                highlights
            } else {
                highlights
                    .iter()
                    .map(|highlight| Highlight {
                        range: shift_char(highlight.range.start)..shift_char(highlight.range.end),
                        style: highlight.style,
                    })
                    .collect::<Vec<_>>()
                    .into()
            };
            cached.push_back((lines, highlights));
        }
    }
}

/// Start of the sibling before the node at `byte`, climbing to an ancestor if the node has
/// none. Queries can match a node against its previous sibling, so that sibling is also
/// recomputed after an edit.
fn previous_sibling_start(tree: &Tree, byte: usize) -> usize {
    let Some(mut node) = tree.root_node().descendant_for_byte_range(byte, byte) else {
        return byte;
    };
    loop {
        if let Some(previous) = node.prev_sibling() {
            return previous.start_byte();
        }
        match node.parent() {
            Some(parent) => node = parent,
            None => return byte,
        }
    }
}

/// Converts byte ranges of `spans` to char ranges in place. All boundaries are
/// sorted and converted in one ascending pass.
fn convert_to_chars(text: &Rope, spans: &mut [Span]) {
    let mut bounds: Vec<usize> = spans
        .iter()
        .flat_map(|(range, _, _)| [range.start, range.end])
        .collect();
    bounds.sort_unstable();
    bounds.dedup();
    let mut index = CharIndex::new(text);
    let chars: Vec<usize> = bounds.iter().map(|&byte| index.char_at(byte)).collect();
    let convert = |byte: usize| chars[bounds.binary_search(&byte).unwrap()];
    for (range, _, _) in spans {
        *range = convert(range.start)..convert(range.end);
    }
}

/// Ascending byte to char lookup. Counts only the bytes between consecutive
/// queries within a chunk, and jumps through the rope for other chunks.
struct CharIndex<'a> {
    text: &'a Rope,
    chunk: &'a str,
    chunk_byte: usize,
    byte: usize,
    char: usize,
}

impl<'a> CharIndex<'a> {
    fn new(text: &'a Rope) -> Self {
        let (chunk, chunk_byte, char, _) = text.chunk_at_byte(0);
        Self {
            text,
            chunk,
            chunk_byte,
            byte: 0,
            char,
        }
    }

    /// `byte` must be at a char boundary and not smaller than the previous query.
    fn char_at(&mut self, byte: usize) -> usize {
        if byte < self.byte {
            *self = Self::new(self.text);
        }
        if byte > self.chunk_byte + self.chunk.len() {
            let (chunk, chunk_byte, char, _) = self.text.chunk_at_byte(byte);
            self.chunk = chunk;
            self.chunk_byte = chunk_byte;
            self.byte = chunk_byte;
            self.char = char;
        }
        match self
            .chunk
            .get(self.byte - self.chunk_byte..byte - self.chunk_byte)
        {
            Some(part) => self.char += part.chars().count(),
            None => self.char = self.text.byte_to_char(byte),
        }
        self.byte = byte;
        self.char
    }
}

fn is_markdown_fragment(node: Node<'_>) -> bool {
    matches!(node.kind(), "inline" | "pipe_table_cell")
}

fn enclosing_node_range(mut node: Node<'_>, range: Range<usize>) -> Option<Range<usize>> {
    loop {
        let candidate = node.byte_range();
        if node.is_named()
            && !candidate.is_empty()
            && candidate.start <= range.start
            && range.end <= candidate.end
            && candidate != range
        {
            return Some(candidate);
        }
        node = node.parent()?;
    }
}

fn parse(parser: &mut Parser, text: RopeSlice<'_>, old: Option<&Tree>) -> Option<Tree> {
    parser.parse_with_options(
        &mut |byte, _| {
            if byte >= text.len_bytes() {
                return &[][..];
            }
            let (chunk, start, _, _) = text.chunk_at_byte(byte);
            &chunk.as_bytes()[byte - start..]
        },
        old,
        None,
    )
}

fn input_edit(text: &Rope, edit: &TextEdit) -> InputEdit {
    let start_byte = text.char_to_byte(edit.range.start);
    let old_end_byte = text.char_to_byte(edit.range.end);
    let start = point_at(text, start_byte);
    let (bytes, rows, tail_bytes) = match &edit.replacement {
        Replacement::Empty => (0, 0, 0),
        Replacement::Text(text) => {
            let rows = text.bytes().filter(|&byte| byte == b'\n').count();
            let tail = text.rsplit('\n').next().map_or(0, str::len);
            (text.len(), rows, tail)
        }
        Replacement::Rope(text) => {
            let rows = text.len_lines() - 1;
            (
                text.len_bytes(),
                rows,
                text.len_bytes() - text.line_to_byte(rows),
            )
        }
    };
    InputEdit {
        start_byte,
        old_end_byte,
        new_end_byte: start_byte + bytes,
        start_position: start,
        old_end_position: point_at(text, old_end_byte),
        new_end_position: Point::new(
            start.row + rows,
            if rows == 0 {
                start.column + tail_bytes
            } else {
                tail_bytes
            },
        ),
    }
}

fn point_at(text: &Rope, byte: usize) -> Point {
    let row = text.byte_to_line(byte);
    Point::new(row, byte - text.line_to_byte(row))
}

fn resolve_overlaps(spans: &[Span]) -> Vec<Highlight> {
    let mut events = Vec::with_capacity(spans.len() * 2);
    for (index, (range, _, _)) in spans.iter().enumerate() {
        events.push((range.start, true, index));
        events.push((range.end, false, index));
    }
    events.sort_unstable();
    let mut active = BTreeSet::<(Reverse<usize>, usize, usize)>::new();
    let mut result: Vec<Highlight> = Vec::new();
    let mut previous = 0;
    for (pos, starts, index) in events {
        if pos > previous
            && let Some(&(_, _, best)) = active.last()
        {
            let style = spans[best].1;
            if let Some(last) = result
                .last_mut()
                .filter(|last| last.range.end == previous && last.style == style)
            {
                last.range.end = pos;
            } else {
                result.push(Highlight {
                    range: previous..pos,
                    style,
                });
            }
        }
        let (range, _, pattern) = &spans[index];
        let key = (Reverse(range.len()), *pattern, index);
        if starts {
            active.insert(key);
        } else {
            active.remove(&key);
        }
        previous = pos;
    }
    result
}

#[cfg(test)]
mod tests;
