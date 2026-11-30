use ropey::{Rope, RopeSlice};
use std::{ops::Range, sync::Arc};

/// A half-open range of character indices in the input to its batch.
pub struct TextEdit {
    pub range: Range<usize>,
    pub replacement: Replacement,
    inserted: usize,
}

impl TextEdit {
    /// Production code uses `with_len`; this is only for tests that do not know the length.
    #[cfg(test)]
    pub fn new(range: Range<usize>, replacement: Replacement) -> Self {
        let inserted = replacement.len_chars();
        Self::with_len(range, replacement, inserted)
    }

    /// Like `new`, for callers that already know the replacement's char length.
    pub fn with_len(range: Range<usize>, replacement: Replacement, inserted: usize) -> Self {
        Self {
            range,
            replacement,
            inserted,
        }
    }
}

#[derive(Clone)]
pub enum Replacement {
    Empty,
    Text(Arc<str>),
    Rope(Rope),
}

impl Replacement {
    /// Like `Replacement::from(text)`, for callers that already know `text`'s char count.
    pub fn with_len(text: &str, chars: usize) -> Self {
        debug_assert_eq!(text.chars().count(), chars);
        if chars == 0 {
            Self::Empty
        } else {
            Self::Text(Arc::from(text))
        }
    }

    /// Char count of the replacement. O(n) for text, so only tests use it.
    #[cfg(test)]
    pub fn len_chars(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Text(text) => text.chars().count(),
            Self::Rope(rope) => rope.len_chars(),
        }
    }
}

impl From<&str> for Replacement {
    fn from(text: &str) -> Self {
        if text.is_empty() {
            Self::Empty
        } else {
            Self::Text(Arc::from(text))
        }
    }
}

impl From<RopeSlice<'_>> for Replacement {
    fn from(slice: RopeSlice<'_>) -> Self {
        match slice.as_str() {
            Some(text) => Self::from(text),
            None => Self::Rope(Rope::from(slice)),
        }
    }
}

/// Edits are in ascending order and applied from right to left.
pub type EditBatch = Arc<[TextEdit]>;

#[derive(Clone)]
pub struct ChangeSet {
    pub before_version: usize,
    pub after_version: usize,
    pub before: Rope,
    /// Batches run in order. Each batch uses the text left by the preceding batch.
    pub batches: Vec<EditBatch>,
}

impl ChangeSet {
    pub fn map_offset(&self, mut offset: usize) -> usize {
        for batch in &self.batches {
            for edit in batch.iter().rev() {
                let inserted = edit.inserted;
                if offset >= edit.range.end {
                    offset = offset - edit.range.len() + inserted;
                } else if offset >= edit.range.start {
                    offset = edit.range.start + (offset - edit.range.start).min(inserted);
                }
            }
        }
        offset
    }

    pub fn map_unchanged_range(&self, mut range: Range<usize>) -> Option<Range<usize>> {
        for batch in &self.batches {
            let preceding = batch.partition_point(|edit| edit.range.start < range.start);
            if preceding > 0 && batch[preceding - 1].range.end > range.start
                || batch.get(preceding).is_some_and(|edit| {
                    edit.range.start < range.end || edit.range.start == range.start
                })
            {
                return None;
            }
            for edit in &batch[..preceding] {
                let removed = edit.range.len();
                let inserted = edit.inserted;
                range.start = range.start - removed + inserted;
                range.end = range.end - removed + inserted;
            }
        }
        Some(range)
    }
}

/// Sorts `(range, replacement)` pairs by position and checks that none is reversed or
/// overlaps the next one. Empty ranges at the same offset are allowed. Callers that apply
/// the edits as one batch need this check before `apply_format_edits`.
pub fn validate_sorted(edits: &mut [(Range<usize>, String)]) -> Result<(), &'static str> {
    edits.sort_by_key(|(range, _)| (range.start, range.end));
    if edits.iter().any(|(range, _)| range.start > range.end)
        || edits.windows(2).any(|pair| pair[0].0.end > pair[1].0.start)
    {
        return Err("edits overlap or are reversed");
    }
    Ok(())
}

pub fn apply_batch(text: &mut Rope, batch: &[TextEdit]) {
    // Reversing the order also preserves multiple insertions at the same offset.
    for edit in batch.iter().rev() {
        let start = edit.range.start;
        text.remove(edit.range.clone());
        match &edit.replacement {
            Replacement::Empty => {}
            Replacement::Text(replacement) => text.insert(start, replacement),
            Replacement::Rope(replacement) => {
                let suffix = text.split_off(start);
                text.append(replacement.clone());
                text.append(suffix);
            }
        }
    }
}
