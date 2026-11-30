use super::install::{LoadedGrammar, Store};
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

/// Recently computed highlight bands. Cleared on every edit.
const CACHE_ENTRIES: usize = 4;
/// Lines computed beyond each side of a request, so small scrolls hit the cache.
const MIN_MARGIN_LINES: usize = 100;
const PRIORITY_STRIDE: usize = 1_000_000;

pub struct Syntax {
    tree: Option<Tree>,
    cached: VecDeque<(Range<usize>, Rc<[Highlight]>)>,
    version: usize,
    primary: HighlightParser,
    markdown_inline: Option<HighlightParser>,
    injections: Option<InjectionHighlighter>,
}

struct HighlightParser {
    parser: Parser,
    capture_styles: Vec<Option<TextStyle>>,
    /// Trees of markdown fragments from the last query, keyed by their text.
    /// Survives edits, so unchanged fragments are not reparsed.
    fragments: Vec<(String, Tree)>,
    loaded: LoadedGrammar,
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
            fragments: Vec::new(),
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
        let mut previous = std::mem::take(&mut self.fragments);
        let mut used = Vec::new();
        let mut cursor = block.walk();
        'walk: loop {
            let node = cursor.node();
            let range = node.byte_range();
            if range.start < visible.end && visible.start < range.end {
                if is_markdown_fragment(node) {
                    let fragment = text.byte_slice(range.clone());
                    let cached = previous
                        .iter()
                        .position(|(source, _)| fragment == source.as_str());
                    let entry = match cached {
                        Some(index) => Some(previous.swap_remove(index)),
                        None => parse(&mut self.parser, fragment, None)
                            .map(|tree| (fragment.to_string(), tree)),
                    };
                    if let Some((source, tree)) = entry {
                        let local = visible.start.saturating_sub(range.start)
                            ..visible.end.min(range.end) - range.start;
                        self.collect(fragment, &tree, local, range.start, PRIORITY_STRIDE, spans);
                        used.push((source, tree));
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
        self.fragments = used;
    }
}

impl HighlightParser {
    fn parse_fragment(&mut self, fragment: RopeSlice<'_>) -> Option<Tree> {
        let source = fragment.to_string();
        if let Some((_, tree)) = self.fragments.iter().find(|(cached, _)| cached == &source) {
            return Some(tree.clone());
        }
        let tree = parse(&mut self.parser, fragment, None)?;
        self.fragments.push((source, tree.clone()));
        if self.fragments.len() > 64 {
            self.fragments.remove(0);
        }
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
            let Some(grammar) = self.grammars.get(&injection_key(&language)).cloned() else {
                continue;
            };
            for range in content {
                if range.start < visible.end && visible.start < range.end {
                    ranges.push((grammar.clone(), range));
                }
            }
        }

        for (grammar, range) in ranges {
            if !self.parsers.contains_key(&grammar)
                && let Ok(Some(loaded)) = self.store.load(&grammar, None)
                && let Ok(parser) = HighlightParser::new(loaded, &self.theme)
            {
                self.parsers.insert(grammar.clone(), parser);
            }
            let Some(parser) = self.parsers.get_mut(&grammar) else {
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

fn injection_key(name: &str) -> String {
    name.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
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
        if let Some(tree) = &mut old {
            let mut before = change.before.clone();
            for (index, batch) in change.batches.iter().enumerate() {
                for edit in batch.iter().rev() {
                    tree.edit(&input_edit(&before, edit));
                }
                if index + 1 < change.batches.len() {
                    apply_batch(&mut before, batch);
                }
            }
        }
        self.tree = parse(&mut self.primary.parser, text.slice(..), old.as_ref());
        self.version = change.after_version;
        self.cached.clear();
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
            let entry = self.cached.remove(index).unwrap();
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
mod tests {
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
}
