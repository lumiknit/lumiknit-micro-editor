use super::{App, Cmd, Confirm, Popup};
use crate::{buffer::TextEncoding, lsp};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Formatting {
    Shell(u64),
    Lsp(lsp::RequestId),
}

#[derive(Clone, Copy)]
enum AfterSave {
    Stay,
    Close,
    SaveAll { quit: bool },
}

pub(crate) struct SaveRequest {
    document: usize,
    original_path: Option<PathBuf>,
    path: PathBuf,
    encoding: TextEncoding,
    after: AfterSave,
    /// Whether the save runs the formatter and the save hooks. A raw save does neither.
    hooks: bool,
}

impl SaveRequest {
    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }
}

pub(super) struct PendingSave {
    request: SaveRequest,
    formatting: Formatting,
    started: Instant,
}

impl App {
    fn save_request(&self, index: usize, path: PathBuf, after: AfterSave) -> SaveRequest {
        let document = &self.documents[index];
        SaveRequest {
            document: document.id,
            original_path: document.buffer.path.clone(),
            path,
            encoding: document.buffer.encoding(),
            after,
            hooks: true,
        }
    }

    /// A request to save the active document to its own path.
    fn active_save_request(&self, after: AfterSave) -> Result<SaveRequest, String> {
        Ok(self.save_request(self.active_document(), self.require_path()?, after))
    }

    pub(super) fn save_current(&mut self, path: PathBuf) -> Result<(), String> {
        let request = self.save_request(self.active_document(), path, AfterSave::Stay);
        self.start_save(request)
    }

    /// Saves the active document to its own path as it is: no formatter, no save hooks.
    pub(super) fn save_raw(&mut self) -> Result<(), String> {
        let mut request = self.active_save_request(AfterSave::Stay)?;
        request.hooks = false;
        self.start_save(request)
    }

    pub(super) fn save_with_encoding(&mut self, encoding: TextEncoding) -> Result<(), String> {
        let mut request = self.active_save_request(AfterSave::Stay)?;
        request.encoding = encoding;
        self.start_save(request)
    }

    pub(super) fn save_and_close(&mut self) -> Result<(), String> {
        let request = self.active_save_request(AfterSave::Close)?;
        self.start_save(request)
    }

    pub(super) fn ask_overwrite(&mut self) -> Result<(), String> {
        let request = self.active_save_request(AfterSave::Stay)?;
        self.check_save_pending()?;
        self.confirm_overwrite(request);
        Ok(())
    }

    fn confirm_overwrite(&mut self, request: SaveRequest) {
        self.popup = Some(Popup::Confirm(Confirm::Overwrite(request)));
    }

    pub(super) fn overwrite_file(&mut self, request: SaveRequest) -> Result<(), String> {
        self.complete_save(request, true)
    }

    fn check_save_pending(&self) -> Result<(), String> {
        if let Some(pending) = &self.pending_save {
            return Err(format!(
                "{}: a save is already waiting for its formatter",
                pending.request.path.display()
            ));
        }
        Ok(())
    }

    fn start_save(&mut self, request: SaveRequest) -> Result<(), String> {
        self.check_save_pending()?;
        if request.hooks
            && request.original_path.as_ref() == Some(&request.path)
            && self.buffer().format_on_save()
        {
            match self.start_format() {
                Ok(formatting) => {
                    self.pending_save = Some(PendingSave {
                        request,
                        formatting,
                        started: Instant::now(),
                    });
                    return Ok(());
                }
                Err(error) => self.warning(format!("Formatting skipped: {error}")),
            }
        }
        self.complete_save(request, false)
    }

    pub(super) fn settle_save(&mut self, formatting: Formatting, cancelled: bool) {
        if !self.saving_after_format(formatting) {
            return;
        }
        let Some(pending) = self.pending_save.take() else {
            return;
        };
        if cancelled {
            self.info("Save cancelled");
        } else if let Err(error) = self.complete_save(pending.request, false) {
            self.error(error);
        }
    }

    pub(super) fn saving_after_format(&self, formatting: Formatting) -> bool {
        self.pending_save
            .as_ref()
            .is_some_and(|pending| pending.formatting == formatting)
    }

    pub(super) fn discard_pending_save(&mut self, document: usize) {
        if self
            .pending_save
            .as_ref()
            .is_some_and(|pending| pending.request.document == document)
        {
            let Some(pending) = self.pending_save.take() else {
                return;
            };
            if let Formatting::Lsp(id) = pending.formatting {
                self.lsp.cancel_formatting(id);
            }
        }
    }

    pub(super) fn check_lsp_save(&mut self) -> bool {
        let Some(PendingSave {
            formatting: Formatting::Lsp(id),
            started,
            ..
        }) = &self.pending_save
        else {
            return false;
        };
        let id = *id;
        if started.elapsed() < Duration::from_secs(10) && self.lsp.formatting_pending(id) {
            return false;
        }
        self.lsp.cancel_formatting(id);
        self.settle_save(Formatting::Lsp(id), false);
        self.warning("Formatting skipped: the language server request ended before formatting");
        true
    }

    fn complete_save(&mut self, request: SaveRequest, force: bool) -> Result<(), String> {
        let after = request.after;
        let Some(index) = self.write_save(request, force)? else {
            return Ok(());
        };
        match after {
            AfterSave::Stay => Ok(()),
            AfterSave::Close => self.close_document(index),
            AfterSave::SaveAll { quit } => self.save_dirty_documents(quit),
        }
    }

    fn write_save(&mut self, request: SaveRequest, force: bool) -> Result<Option<usize>, String> {
        let path = &request.path;
        let index = self
            .documents
            .iter()
            .position(|doc| doc.id == request.document)
            .ok_or("Save cancelled: the buffer was closed")?;
        let old_path = &request.original_path;
        if self.documents[index].buffer.path != *old_path {
            return Err("Save cancelled: the buffer path changed".into());
        }
        if index == self.active_document() {
            self.dismiss_completion();
        }
        let path_changed = old_path.as_ref() != Some(path);
        let limit = self.config.settings.editor.undo_limit;
        if request.hooks {
            self.edit_document(index, |buffer, _| buffer.save_hooks(limit));
        }
        let atomic = self.config.settings.editor.atomic_save;
        match self.documents[index]
            .buffer
            .save_as(path.clone(), force, request.encoding, atomic)
        {
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists && !force && !path_changed =>
            {
                self.warning(format!("{} changed on disk", path.display()));
                self.confirm_overwrite(request);
                return Ok(None);
            }
            result => result.map_err(|error| format!("{}: {error}", path.display()))?,
        }
        if path_changed {
            self.info(format!("Saved {}", path.display()));
            self.navigation.rename(request.document, path);
            if let Some(old_path) = old_path {
                self.lsp.close(old_path);
            }
            self.documents[index].chosen_language = None;
            self.refresh_document_settings(index);
            self.attach_lsp(index);
        }
        self.update_saved_comparison(index);
        self.refresh_git(index);
        self.lsp.save(path, self.documents[index].buffer.text());
        Ok(Some(index))
    }

    pub(super) fn save_all(&mut self) -> Result<(), String> {
        self.save_dirty_documents(false)
    }

    pub(super) fn save_all_and_quit(&mut self) -> Result<(), String> {
        self.save_dirty_documents(true)
    }

    fn save_dirty_documents(&mut self, quit: bool) -> Result<(), String> {
        self.check_save_pending()?;
        if let Some(index) = self
            .documents
            .iter()
            .position(|doc| doc.buffer.dirty() && doc.buffer.path.is_none())
        {
            self.select_document(index);
            if quit {
                self.explorer(true)?;
                self.commands.push_front(Cmd::FileSaveAllQuit);
                return Ok(());
            }
            return Err("An unsaved buffer has no path. Use Save File As.".into());
        }
        for index in 0..self.documents.len() {
            let buffer = &self.documents[index].buffer;
            if !buffer.dirty() {
                continue;
            }
            // Bulk saves run the synchronous save hooks. Single-buffer saves can also format.
            let Some(path) = buffer.path.clone() else {
                return Err(internal_error!(
                    "a dirty buffer without a path reached save all"
                ));
            };
            let request = self.save_request(index, path, AfterSave::SaveAll { quit });
            match self.write_save(request, false) {
                Ok(Some(_)) => {}
                Ok(None) => return Ok(()),
                Err(error) => {
                    self.select_document(index);
                    return Err(error);
                }
            }
        }
        if quit {
            self.quit = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
