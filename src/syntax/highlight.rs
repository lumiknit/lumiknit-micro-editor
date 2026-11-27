use super::install::LoadedGrammar;
use crate::{
    edit::{ChangeSet, Replacement, TextEdit, apply_batch},
    theme::{TextStyle, Theme},
};
use ropey::{Rope, RopeSlice};
use std::{cmp::Reverse, collections::BTreeSet, ops::Range, rc::Rc};
use tree_sitter::{InputEdit, Node, Parser, Point, QueryCursor, StreamingIterator, Tree};

#[derive(PartialEq, Eq)]
pub struct Highlight {
    pub range: Range<usize>,
    pub style: TextStyle,
}

pub struct Syntax {
    tree: Option<Tree>,
    cached: Option<(Range<usize>, Rc<[Highlight]>)>,
    version: usize,
    primary: HighlightParser,
    markdown_inline: Option<HighlightParser>,
}

struct HighlightParser {
    parser: Parser,
    capture_styles: Vec<Option<TextStyle>>,
    // The parser and trees are dropped before unloading the native library.
    loaded: LoadedGrammar,
}

type Span = (Range<usize>, TextStyle, usize);

impl HighlightParser {
    fn new(loaded: LoadedGrammar, theme: &Theme) -> Result<Self, String> {
        let mut parser = Parser::new();
        parser
            .set_language(&loaded.grammar.language)
            .map_err(|error| error.to_string())?;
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
            loaded,
        })
    }

    fn collect(
        &self,
        text: RopeSlice<'_>,
        tree: &Tree,
        visible: Range<usize>,
        offset: usize,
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
                spans.push((offset + start..offset + end, style, matched.pattern_index));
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
        let mut cursor = block.walk();
        loop {
            let node = cursor.node();
            let range = node.byte_range();
            if range.start < visible.end && visible.start < range.end {
                if is_markdown_fragment(node) {
                    let fragment = text.byte_slice(range.clone());
                    if let Some(tree) = parse(&mut self.parser, fragment, None) {
                        let local = visible.start.saturating_sub(range.start)
                            ..visible.end.min(range.end) - range.start;
                        self.collect(fragment, &tree, local, range.start, spans);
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
                    return;
                }
            }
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
            cached: None,
            version,
            primary,
            markdown_inline: None,
        })
    }

    pub fn set_markdown_inline(
        &mut self,
        loaded: LoadedGrammar,
        theme: &Theme,
    ) -> Result<(), String> {
        self.markdown_inline = Some(HighlightParser::new(loaded, theme)?);
        self.cached = None;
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
        self.cached = None;
    }

    pub fn highlights(&mut self, text: &Rope, lines: Range<usize>) -> Option<Rc<[Highlight]>> {
        let tree = self.tree.as_ref()?;
        if lines.is_empty() {
            return None;
        }
        if let Some((range, highlights)) = &self.cached
            && *range == lines
        {
            return Some(highlights.clone());
        }
        let visible =
            text.line_to_byte(lines.start)..text.line_to_byte(lines.end.min(text.len_lines()));
        let mut spans = Vec::new();
        self.primary
            .collect(text.slice(..), tree, visible.clone(), 0, &mut spans);
        if let Some(inline) = &mut self.markdown_inline {
            inline.collect_markdown_inline(text, tree, visible, &mut spans);
        }
        for (range, _, _) in &mut spans {
            *range = text.byte_to_char(range.start)..text.byte_to_char(range.end);
        }
        let highlights: Rc<[Highlight]> = Rc::from(resolve_overlaps(&spans));
        self.cached = Some((lines, highlights.clone()));
        Some(highlights)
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
}
