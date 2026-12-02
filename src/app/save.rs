use super::{App, Confirm, Popup};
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
        if request.original_path.as_ref() == Some(&request.path) && self.buffer().format_on_save() {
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
        self.edit_document(index, |buffer, _| buffer.save_hooks(limit));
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
                self.commands
                    .push_front(const { super::builtin("file:save_all_quit") });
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
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn save_all_quit_waits_for_the_conflicting_document_even_when_another_is_active() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.txt");
        let second = dir.path().join("second.txt");
        std::fs::write(&first, "old\n").unwrap();
        std::fs::write(&second, "other\n").unwrap();
        let mut app = App::for_tests(vec![first.clone(), second.clone()]);
        app.select_document(0);
        app.paste("mine\n");
        app.select_document(1);
        app.paste("also mine\n");
        std::fs::write(&first, "external\n").unwrap();

        app.save_all_and_quit().unwrap();
        assert!(matches!(
            app.popup,
            Some(Popup::Confirm(Confirm::Overwrite(_)))
        ));
        assert!(!app.quit);
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "external\n");
        assert_eq!(std::fs::read_to_string(&second).unwrap(), "other\n");
        app.key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(!app.quit);
        assert!(app.documents.iter().all(|doc| doc.buffer.dirty()));

        app.save_all_and_quit().unwrap();
        app.key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(app.quit);
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "mine\nold\n");
        assert_eq!(
            std::fs::read_to_string(&second).unwrap(),
            "also mine\nother\n"
        );
    }

    #[test]
    fn cancelling_overwrite_keeps_the_original_encoding() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "old").unwrap();
        let mut app = App::for_tests(vec![path.clone()]);
        let original = app.buffer().encoding();
        let encoding = TextEncoding {
            codec: encoding_rs::UTF_16LE,
            bom: true,
        };
        app.paste("new");
        std::fs::write(&path, "external").unwrap();

        app.save_with_encoding(encoding).unwrap();
        assert!(matches!(
            app.popup,
            Some(Popup::Confirm(Confirm::Overwrite(_)))
        ));
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.buffer().encoding(), original);
        assert_eq!(std::fs::read_to_string(path).unwrap(), "external");
    }

    #[test]
    fn save_as_detects_language_from_the_new_path() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        std::fs::write(
            &config_path,
            "[languages.rust.lsp]\nenabled = false\n[languages.toml.lsp]\nenabled = false\n",
        )
        .unwrap();
        let config = Config::load(&config_path).unwrap();
        let mut app = App::with_config(Vec::new(), None, config, None).unwrap();
        app.set_language(Some("toml".into())).unwrap();
        assert_eq!(app.buffer().comment_tokens().0, Some("#"));
        app.paste("fn main() {}\n");

        let path = dir.path().join("main.rs");
        app.save_as(&path).unwrap();
        let document = &app.documents[app.active_document()];
        assert!(document.chosen_language.is_none());
        let (name, rule) = document.language(&app.config.languages).unwrap();
        assert_eq!(name, "rust");
        assert_eq!(rule.grammar.as_deref(), Some("rust"));
        assert_eq!(app.buffer().comment_tokens().0, Some("//"));

        app.set_language(Some("toml".into())).unwrap();
        app.save_as(&path).unwrap();
        assert_eq!(app.buffer().comment_tokens().0, Some("#"));
    }

    #[test]
    fn save_reports_new_path_but_saves_to_the_same_path_quietly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.txt");
        let mut app = App::for_tests(vec![]);
        app.paste("notes\n");
        app.save_as(&path).unwrap();
        let path = app.buffer().path.clone().unwrap();
        assert_eq!(
            app.latest_notice().unwrap().text,
            format!("Saved {}", path.display())
        );
        app.clear_notices();

        app.paste("more\n");
        app.save_all().unwrap();
        app.paste("again\n");
        app.save_current(path).unwrap();
        assert!(!app.buffer().dirty());
        assert!(app.notices().is_empty());
    }

    #[test]
    fn save_applies_hooks_and_still_saves_when_the_formatter_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        std::fs::write(
            &config_path,
            "[languages.default]\nformat_on_save = true\ntrim_trailing_whitespace = true\n",
        )
        .unwrap();
        let config = Config::load(&config_path).unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "a\n").unwrap();
        let mut app = App::with_config(vec![path.clone()], None, config, None).unwrap();
        // The opened path is canonical, which can differ from the temp dir path (macOS /var).
        let path = app.buffer().path.clone().unwrap();
        app.paste("b  \n");
        app.save_current(path.clone()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "b\na\n");
        assert!(!app.buffer().dirty());
        assert!(app.pending_save.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn atomic_save_setting_reaches_the_save_path() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.toml");
        std::fs::write(&config_path, "[editor]\natomic_save = false\n").unwrap();
        let config = Config::load(&config_path).unwrap();
        let path = dir.path().join("notes.txt");
        std::fs::write(&path, "a\n").unwrap();
        let inode = std::fs::metadata(&path).unwrap().ino();
        let mut app = App::with_config(vec![path.clone()], None, config, None).unwrap();
        let path = app.buffer().path.clone().unwrap();
        app.paste("b\n");
        app.save_current(path.clone()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "b\na\n");
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
    }
}
