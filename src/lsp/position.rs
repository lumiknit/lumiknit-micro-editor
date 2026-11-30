use crate::edit::{ChangeSet, Replacement, apply_batch};
use crate::textutil::{contains_lone_cr, cr_ends_line, line_content_end, splits_crlf};
use lsp_types::{Position, Range};
use ropey::Rope;
use serde_json::{Value, json};

#[derive(Clone, Copy, Default)]
pub enum Encoding {
    Utf8,
    #[default]
    Utf16,
    Utf32,
}

/// How lines are split. Ropey breaks lines at LF and CRLF only, while LSP also breaks at a
/// lone CR, so documents with a lone CR need their own line starts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lines {
    Ropey,
    LoneCr,
}

/// Converts char offsets to and from LSP positions for one document.
///
/// Building this scans nothing: the caller passes whether the text may contain a lone CR
/// (`OpenDocument::full_sync`), and that flag is kept up to date as edits arrive. Use
/// [`Positions::of`] only for one-off conversions on text that is not tracked.
#[derive(Clone, Copy)]
pub struct Positions {
    encoding: Encoding,
    lines: Lines,
}

impl Positions {
    /// `lone_cr` must be true if the text may contain a lone CR. False is only correct when
    /// no text the positions refer to ever contained one. Passing true is always correct,
    /// just slower.
    pub fn new(encoding: Encoding, lone_cr: bool) -> Self {
        let lines = if lone_cr {
            Lines::LoneCr
        } else {
            Lines::Ropey
        };
        Self { encoding, lines }
    }

    /// Scans `text` once to decide the line mode.
    pub fn of(encoding: Encoding, text: &Rope) -> Self {
        Self::new(encoding, contains_lone_cr(text))
    }

    pub fn position(self, text: &Rope, offset: usize) -> Position {
        let (line, start) = locate_line(self.lines, text, offset);
        let column = match self.encoding {
            Encoding::Utf8 => text.char_to_byte(offset) - text.char_to_byte(start),
            Encoding::Utf16 => text.char_to_utf16_cu(offset) - text.char_to_utf16_cu(start),
            Encoding::Utf32 => offset - start,
        };
        Position::new(line as u32, column as u32)
    }

    pub fn offset(self, text: &Rope, position: Position) -> Option<usize> {
        // The column is clamped to the line content, so it never lands after a line break.
        let (start, end) = line_bounds(self.lines, text, position.line as usize)?;
        let column = position.character as usize;
        Some(match self.encoding {
            Encoding::Utf8 => {
                text.byte_to_char((text.char_to_byte(start) + column).min(text.char_to_byte(end)))
            }
            Encoding::Utf16 => text.utf16_cu_to_char(
                (text.char_to_utf16_cu(start) + column).min(text.char_to_utf16_cu(end)),
            ),
            Encoding::Utf32 => (start + column).min(end),
        })
    }

    /// Text edits must identify exact character boundaries in the negotiated encoding.
    pub fn edit_range(self, text: &Rope, range: Range) -> Option<std::ops::Range<usize>> {
        let exact = |position| {
            self.offset(text, position)
                .filter(|&offset| self.position(text, offset) == position)
        };
        let start = exact(range.start)?;
        let end = exact(range.end)?;
        (start <= end).then_some(start..end)
    }

    /// Incremental `didChange` content changes. `text` is the document after `change`.
    pub(super) fn changes(self, change: &ChangeSet, text: &Rope) -> Vec<Value> {
        let mut before = change.before.clone();
        let mut changes = Vec::new();
        for (index, batch) in change.batches.iter().enumerate() {
            // Every edit in a batch is positioned against the text before the batch.
            for edit in batch.iter().rev() {
                if splits_crlf(&before, edit.range.start) || splits_crlf(&before, edit.range.end) {
                    let range = Range::new(
                        Position::new(0, 0),
                        self.position(&change.before, change.before.len_chars()),
                    );
                    return vec![json!({ "range": range, "text": text.to_string() })];
                }
                let range = Range::new(
                    self.position(&before, edit.range.start),
                    self.position(&before, edit.range.end),
                );
                changes.push(match &edit.replacement {
                    Replacement::Empty => json!({ "range": range, "text": "" }),
                    Replacement::Text(text) => json!({ "range": range, "text": text.as_ref() }),
                    Replacement::Rope(text) => json!({ "range": range, "text": text.to_string() }),
                });
            }
            if index + 1 < change.batches.len() {
                apply_batch(&mut before, batch);
            }
        }
        changes
    }
}

/// Char offsets where each line starts when lone CRs also break lines. The first is always 0.
fn lone_cr_starts(text: &Rope) -> impl Iterator<Item = usize> + '_ {
    let mut chars = text.chars().enumerate().peekable();
    std::iter::once(0).chain(std::iter::from_fn(move || {
        while let Some((index, ch)) = chars.next() {
            let breaks = match ch {
                '\n' => true,
                '\r' => cr_ends_line(chars.peek().map(|&(_, next)| next)),
                _ => false,
            };
            if breaks {
                return Some(index + 1);
            }
        }
        None
    }))
}

/// Returns the line containing `offset` and the char index where that line starts.
fn locate_line(lines: Lines, text: &Rope, offset: usize) -> (usize, usize) {
    match lines {
        Lines::Ropey => {
            let line = text.char_to_line(offset);
            (line, text.line_to_char(line))
        }
        Lines::LoneCr => lone_cr_starts(text)
            .take_while(|&start| start <= offset)
            .enumerate()
            .last()
            .unwrap_or((0, 0)),
    }
}

/// Returns the content bounds (start, end) of `line` in char indices, without its break.
fn line_bounds(lines: Lines, text: &Rope, line: usize) -> Option<(usize, usize)> {
    match lines {
        Lines::Ropey => {
            if line >= text.len_lines() {
                return None;
            }
            let start = text.line_to_char(line);
            Some((start, line_content_end(text, line)))
        }
        Lines::LoneCr => {
            let start = lone_cr_starts(text).nth(line)?;
            let end = text
                .chars_at(start)
                .position(|ch| matches!(ch, '\r' | '\n'))
                .map_or(text.len_chars(), |length| start + length);
            Some((start, end))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::{Buffer, Edit, Selection};

    #[test]
    fn positions_count_negotiated_columns_and_clamp_before_crlf() {
        let text = Rope::from_str("한😀x\r\nnext");
        for (encoding, column) in [
            (Encoding::Utf8, 7),
            (Encoding::Utf16, 3),
            (Encoding::Utf32, 2),
        ] {
            let positions = Positions::of(encoding, &text);
            assert_eq!(positions.position(&text, 2), Position::new(0, column));
            assert_eq!(positions.offset(&text, Position::new(0, column)), Some(2));
            assert_eq!(positions.offset(&text, Position::new(0, 500)), Some(3));
            assert_eq!(positions.offset(&text, Position::new(1, 0)), Some(5));
            assert_eq!(positions.offset(&text, Position::new(2, 0)), None);
        }
    }

    #[test]
    fn lone_carriage_returns_break_lines_like_lsp() {
        // Ropey sees two lines here ("x\r\n" and "y\rz"); LSP sees three: "x", "y", "z".
        let text = Rope::from_str("x\r\ny\rz");
        let positions = Positions::of(Encoding::Utf16, &text);
        assert_eq!(positions.position(&text, 3), Position::new(1, 0));
        assert_eq!(positions.position(&text, 5), Position::new(2, 0));
        assert_eq!(positions.position(&text, 4), Position::new(1, 1));
        assert_eq!(positions.offset(&text, Position::new(1, 0)), Some(3));
        assert_eq!(positions.offset(&text, Position::new(2, 9)), Some(6));
        assert_eq!(positions.offset(&text, Position::new(0, 9)), Some(1));
        assert_eq!(positions.offset(&text, Position::new(3, 0)), None);
    }

    #[test]
    fn cached_lone_cr_flag_selects_the_matching_line_mode() {
        // With the flag off, ropey's CRLF-only line starts are used on text that has no lone CR.
        let text = Rope::from_str("a\r\nb");
        let ropey = Positions::new(Encoding::Utf16, false);
        assert_eq!(ropey.position(&text, 3), Position::new(1, 0));
        assert_eq!(ropey.offset(&text, Position::new(1, 0)), Some(3));
        // Turning the flag on gives the same answers for text without lone CRs.
        let lsp = Positions::new(Encoding::Utf16, true);
        assert_eq!(lsp.position(&text, 3), Position::new(1, 0));
        assert_eq!(lsp.offset(&text, Position::new(1, 0)), Some(3));
    }

    #[test]
    fn incrementally_replays_multicursor_edits_and_undo_in_protocol_order() {
        let mut buffer = Buffer::new(None).unwrap();
        buffer.type_text("😀a\n😀b", Edit::Command, 10);
        buffer.set_selections(vec![Selection::cursor(1), Selection::cursor(4)]);
        let original = buffer.text().clone();
        let change = buffer.type_text("한\n", Edit::Command, 10).unwrap();
        let updated = buffer.text().clone();
        let changes = Positions::of(Encoding::Utf16, &change.before).changes(&change, &updated);
        assert_eq!(
            changes[0]["range"]["start"],
            json!({ "line": 1, "character": 2 })
        );
        assert_eq!(
            changes[1]["range"]["start"],
            json!({ "line": 0, "character": 2 })
        );
        assert_eq!(replay(original.clone(), &changes), updated);
        let undo = buffer.history(false).unwrap();
        let undo_changes = Positions::of(Encoding::Utf16, &undo.before).changes(&undo, buffer.text());
        assert_eq!(replay(updated, &undo_changes), original);
    }

    fn replay(mut text: Rope, changes: &[Value]) -> Rope {
        let positions = Positions::new(Encoding::Utf16, false);
        for edit in changes {
            let range: Range = serde_json::from_value(edit["range"].clone()).unwrap();
            let start = positions.offset(&text, range.start).unwrap();
            let end = positions.offset(&text, range.end).unwrap();
            text.remove(start..end);
            text.insert(start, edit["text"].as_str().unwrap());
        }
        text
    }
}
