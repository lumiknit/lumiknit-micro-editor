use super::*;

impl App {
    pub(super) fn confirm(&mut self, confirmation: Confirm) -> Result<(), String> {
        match confirmation {
            Confirm::Quit => self.quit = true,
            Confirm::CloseBuffer => self.close_buffer()?,
            Confirm::CloseAll => commands::file::close_all_buffers(self)?,
            Confirm::Reload => self.reload_buffers(Some(self.active_document()), None)?,
            Confirm::ReloadAll => self.reload_buffers(None, None)?,
            Confirm::ReopenEncoding => {
                let encoding = self.pending_encoding.take();
                self.reload_buffers(Some(self.active_document()), encoding)?;
            }
            Confirm::Overwrite(request) => self.overwrite_file(request)?,
        }
        Ok(())
    }
}

/// Most unsaved buffers a confirm dialog names before it says how many are left out.
pub(crate) const UNSAVED_LIST_MAX: usize = 8;

impl App {
    /// Labels of the buffers with unsaved changes, the active one first. At most
    /// `UNSAVED_LIST_MAX` are named; a last line counts the rest.
    pub fn unsaved_labels(&self) -> Vec<String> {
        let active = self.active_document();
        let mut dirty: Vec<usize> = (0..self.documents.len())
            .filter(|&index| self.documents[index].buffer.dirty())
            .collect();
        if let Some(position) = dirty.iter().position(|&index| index == active) {
            dirty.remove(position);
            dirty.insert(0, active);
        }
        let mut labels: Vec<String> = dirty
            .iter()
            .take(UNSAVED_LIST_MAX)
            .map(|&index| super::buffer_label(&self.documents[index]))
            .collect();
        let rest = dirty.len().saturating_sub(UNSAVED_LIST_MAX);
        if rest > 0 {
            labels.push(format!("… and {rest} more"));
        }
        labels
    }
}
