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
