use super::*;

impl Buffer {
    /// The language's line comment token and block delimiters, if any.
    pub fn comment_tokens(&self) -> (Option<&str>, Option<(&str, &str)>) {
        (
            self.editing.comment.as_deref(),
            self.editing
                .block_comment
                .as_ref()
                .map(|(open, close)| (open.as_str(), close.as_str())),
        )
    }

    /// Toggles comments on the lines of every selection, or on the cursor lines when nothing
    /// is selected. Blank lines are skipped. With a line token, the lines are uncommented
    /// when all of them already are, and otherwise commented at the smallest indent. Without
    /// one, each selection (or each cursor line's text) is wrapped in the block delimiters, or
    /// unwrapped when it already has them. The whole edit is one undo step.
    pub fn toggle_comment(&mut self, undo_limit: usize) -> Option<ChangeSet> {
        let (line_token, block) = self.comment_tokens();
        let line_token = line_token.map(str::to_owned);
        let block = block.map(|(open, close)| (open.to_owned(), close.to_owned()));
        match (line_token, block) {
            (Some(token), _) => self.toggle_line_comment(&token, undo_limit),
            (None, Some((open, close))) => self.toggle_block_comment(&open, &close, undo_limit),
            (None, None) => None,
        }
    }

    /// Lines touched by the selections, with the indent width of each non-blank line.
    pub(super) fn text_lines_with_indent(&self) -> Vec<(usize, usize)> {
        self.selected_lines()
            .into_iter()
            .filter_map(|line| {
                let text = self.text.line(line);
                let len = line_content_len(text);
                let indent = text
                    .chars()
                    .take(len)
                    .take_while(|&ch| is_indent(ch))
                    .count();
                (indent < len).then_some((line, indent))
            })
            .collect()
    }

    pub(super) fn toggle_line_comment(
        &mut self,
        token: &str,
        undo_limit: usize,
    ) -> Option<ChangeSet> {
        let token = token.trim_end();
        let targets = self.text_lines_with_indent();
        if targets.is_empty() {
            return None;
        }
        let text = &self.text;
        let rest_of = |line: usize, indent: usize| text.line(line).slice(indent..);
        let token_chars = token.chars().count();
        let all_commented = targets.iter().all(|&(line, indent)| {
            rest_of(line, indent)
                .chars()
                .take(token_chars)
                .eq(token.chars())
        });
        let mut edits = Vec::with_capacity(targets.len());
        if all_commented {
            for &(line, indent) in &targets {
                let start = text.line_to_char(line) + indent;
                let mut len = token_chars;
                if rest_of(line, indent).chars().nth(token_chars) == Some(' ') {
                    len += 1;
                }
                edits.push((start..start + len, String::new()));
            }
        } else {
            let column = targets.iter().map(|&(_, indent)| indent).min().unwrap_or(0);
            let insert = format!("{token} ");
            for &(line, _) in &targets {
                let start = text.line_to_char(line) + column;
                edits.push((start..start, insert.clone()));
            }
        }
        self.apply_format_edits(edits, undo_limit)
    }

    pub(super) fn toggle_block_comment(
        &mut self,
        open: &str,
        close: &str,
        undo_limit: usize,
    ) -> Option<ChangeSet> {
        let (open, close) = (open.trim(), close.trim());
        let ranges: Vec<Range<usize>> = if self.has_selection() {
            Selection::ranges(&self.selections)
        } else {
            self.text_lines_with_indent()
                .into_iter()
                .map(|(line, indent)| {
                    let start = self.text.line_to_char(line);
                    let len = line_content_len(self.text.line(line));
                    start + indent..start + len
                })
                .collect()
        };
        let mut edits = Vec::with_capacity(ranges.len() * 2);
        for range in ranges {
            let text = self.text.slice(range.clone()).to_string();
            // Unwrapping also removes the single space that a wrap adds inside the delimiters.
            let unwrapped = text
                .strip_prefix(open)
                .and_then(|rest| rest.strip_suffix(close))
                .map(|inner| {
                    (
                        open.chars().count() + usize::from(inner.starts_with(' ')),
                        close.chars().count() + usize::from(inner.ends_with(' ')),
                    )
                });
            match unwrapped {
                Some((open_remove, close_remove)) if open_remove + close_remove <= range.len() => {
                    edits.push((range.start..range.start + open_remove, String::new()));
                    edits.push((range.end - close_remove..range.end, String::new()));
                }
                _ => {
                    edits.push((range.start..range.start, format!("{open} ")));
                    edits.push((range.end..range.end, format!(" {close}")));
                }
            }
        }
        self.apply_format_edits(edits, undo_limit)
    }
}
