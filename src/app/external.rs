//! Files changed on disk by other programs. The check runs when the terminal gains focus.

use super::App;
use crate::buffer::{DiskState, Selection};

impl App {
    /// Compares every file buffer with its file. An unmodified buffer whose file changed is
    /// reloaded, and its cursors are kept where they fit. A modified one only gets a warning,
    /// and so does a file that was deleted.
    pub fn check_external_changes(&mut self) {
        for index in 0..self.documents.len() {
            let buffer = &self.documents[index].buffer;
            let Some(path) = buffer.path.clone() else {
                continue;
            };
            let name = path.display().to_string();
            let state = buffer.disk_state();
            let dirty = buffer.dirty();
            match state {
                DiskState::Unchanged => {}
                DiskState::Deleted => self.warning(format!("{name} was deleted on disk")),
                DiskState::Changed if dirty => self.warning(format!(
                    "{name} changed on disk (buffer:reload to discard)"
                )),
                DiskState::Changed => {
                    let selections = self.documents[index].buffer.selections().to_vec();
                    if let Err(error) = self.reload_buffers(Some(index)) {
                        self.error(error);
                        continue;
                    }
                    let buffer = &mut self.documents[index].buffer;
                    let len = buffer.text().len_chars();
                    let clamped = selections
                        .into_iter()
                        .map(|selection| Selection {
                            anchor: selection.anchor.min(len),
                            head: selection.head.min(len),
                        })
                        .collect();
                    buffer.set_selections(clamped);
                    self.info(format!("Reloaded {name}"));
                }
            }
        }
    }
}
