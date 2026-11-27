use ropey::{Rope, RopeSlice};
use std::{ops::Range, sync::Arc};

/// A half-open range of character indices in the input to its batch.
pub struct TextEdit {
    pub range: Range<usize>,
    pub replacement: Replacement,
}

#[derive(Clone)]
pub enum Replacement {
    Empty,
    Text(Arc<str>),
    Rope(Rope),
}

impl Replacement {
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

pub struct ChangeSet {
    pub before_version: usize,
    pub after_version: usize,
    pub before: Rope,
    /// Batches run in order. Each batch uses the text left by the preceding batch.
    pub batches: Vec<EditBatch>,
}

impl ChangeSet {
    pub fn unchanged_prefix_lines(&self) -> usize {
        // The prefix before every batch's first edit is unchanged across all batches.
        let first = self
            .batches
            .iter()
            .map(|batch| batch[0].range.start)
            .min()
            .unwrap_or(0);
        self.before.char_to_line(first)
    }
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
