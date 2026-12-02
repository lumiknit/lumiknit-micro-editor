//! Files changed on disk by other programs. The check runs when the terminal gains focus.

use super::App;
use crate::buffer::DiskState;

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
                DiskState::Changed if dirty => {
                    self.warning(format!("{name} changed on disk (buffer:reload to discard)"))
                }
                DiskState::Changed => match self.read_buffers_from_disk(Some(index), None) {
                    // Applied directly rather than through `reload_buffers`, so this is the
                    // only notice for the reload.
                    Ok(reloaded) => {
                        self.apply_reloads(reloaded);
                        self.info(format!("Reloaded {name}"));
                    }
                    Err(error) => self.error(error),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests;
