use crate::edit::ChangeSet;
use std::path::{Path, PathBuf};

pub struct Location {
    pub document: usize,
    pub path: Option<PathBuf>,
    pub offset: usize,
}

#[derive(Default)]
pub struct History {
    back: Vec<Location>,
    forward: Vec<Location>,
}

impl History {
    pub fn record(&mut self, previous: Location) {
        self.back.push(previous);
        self.forward.clear();
    }

    pub fn pop(&mut self, forward: bool) -> Option<Location> {
        if forward {
            self.forward.pop()
        } else {
            self.back.pop()
        }
    }

    pub fn push(&mut self, location: Location, forward: bool) {
        if forward {
            self.forward.push(location);
        } else {
            self.back.push(location);
        }
    }

    pub fn reopen(&mut self, document: usize, path: &Path) {
        for location in self.back.iter_mut().chain(&mut self.forward) {
            if location.path.as_deref() == Some(path) {
                location.document = document;
            }
        }
    }

    pub fn rename(&mut self, document: usize, path: &Path) {
        for location in self.back.iter_mut().chain(&mut self.forward) {
            if location.document == document {
                location.path = Some(path.to_owned());
            }
        }
    }

    pub fn apply_change(&mut self, document: usize, change: &ChangeSet) {
        let mut locations: Vec<_> = self
            .back
            .iter_mut()
            .chain(&mut self.forward)
            .filter(|location| location.document == document)
            .collect();
        if locations.is_empty() {
            return;
        }
        for batch in &change.batches {
            for edit in batch.iter().rev() {
                let inserted = edit.replacement.len_chars();
                for location in &mut locations {
                    if location.offset >= edit.range.end {
                        location.offset = location.offset - edit.range.len() + inserted;
                    } else if location.offset >= edit.range.start {
                        location.offset =
                            edit.range.start + (location.offset - edit.range.start).min(inserted);
                    }
                }
            }
        }
    }
}
