//! Saving: the save hooks (trailing whitespace, final newline) and `format_on_save`.
//!
//! Formatting is asynchronous, so a save with `format_on_save` is parked in
//! `pending_save`. It resumes when the formatter's shell job finishes or its LSP reply
//! arrives, whatever the outcome. A failed formatter still saves the buffer.

use super::{App, Confirm, Popup};
use std::path::PathBuf;

/// What a formatting request reports back through: a shell job (which can be cancelled),
/// or a language server reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Formatting {
    Shell(u64),
    Lsp,
}

/// A save waiting for its formatter.
pub(super) struct PendingSave {
    document: usize,
    path: PathBuf,
    force: bool,
    formatting: Formatting,
}

impl App {
    /// Saves the active document to `path`. With `format_on_save`, the formatter runs first
    /// and the save follows when it finishes.
    pub(super) fn save_current(&mut self, path: PathBuf, force: bool) -> Result<(), String> {
        let index = self.active_document();
        let formats = self.buffer().format_on_save()
            && self.buffer().path.as_ref() == Some(&path)
            && self.pending_save.is_none();
        if formats {
            let document = self.documents[index].id;
            match self.start_format() {
                Ok(formatting) => {
                    self.pending_save = Some(PendingSave {
                        document,
                        path,
                        force,
                        formatting,
                    });
                    return Ok(());
                }
                Err(error) => self.warning(format!("Formatting skipped: {error}")),
            }
        }
        self.save_document(index, path, force)
    }

    /// Settles the save that waits for `formatting`: it saves, or is dropped when
    /// `cancelled`. Replies for other formatting requests are ignored.
    pub(super) fn settle_save(&mut self, formatting: Formatting, cancelled: bool) {
        if self
            .pending_save
            .as_ref()
            .is_none_or(|pending| pending.formatting != formatting)
        {
            return;
        }
        let PendingSave {
            document,
            path,
            force,
            ..
        } = self.pending_save.take().expect("checked pending save");
        if cancelled {
            self.info("Save cancelled");
            return;
        }
        match self.documents.iter().position(|doc| doc.id == document) {
            Some(index) => {
                if let Err(error) = self.save_document(index, path, force) {
                    self.error(error);
                }
            }
            None => self.warning("Save cancelled: the buffer was closed"),
        }
    }

    /// Runs the save hooks on the document at `index`, then writes it to `path`.
    pub(super) fn save_document(
        &mut self,
        index: usize,
        path: PathBuf,
        force: bool,
    ) -> Result<(), String> {
        let limit = self.config.settings.editor.undo_limit;
        if !self.pane_read_only(self.active_pane()) {
            self.edit_document(index, |buffer, _| buffer.save_hooks(limit));
        }
        let old_path = self.documents[index].buffer.path.clone();
        let path_changed = old_path.as_ref() != Some(&path);
        let atomic = self.config.settings.editor.atomic_save;
        match self.documents[index].buffer.save(path.clone(), force, atomic) {
            // The file changed on disk since it was read. Ask before overwriting it.
            Err(error)
                if error.kind() == std::io::ErrorKind::AlreadyExists
                    && !force
                    && !path_changed =>
            {
                self.popup = Some(Popup::Confirm(Confirm::Overwrite));
                self.warning(format!("{} changed on disk", path.display()));
                return Ok(());
            }
            result => result.map_err(|error| format!("{}: {error}", path.display()))?,
        }
        self.info(format!("Saved {}", path.display()));
        if path_changed {
            self.navigation.rename(self.documents[index].id, &path);
            if let Some(old_path) = old_path {
                self.lsp.close(&old_path);
            }
            if let Err(error) = self.documents[index].configure(&self.store, &self.config) {
                self.error(format!("Tree-sitter: {error}"));
            }
            self.attach_lsp(index);
        }
        self.update_saved_comparison(index);
        self.refresh_git(index);
        self.lsp.save(&path, self.documents[index].buffer.text());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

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
        app.save_current(path.clone(), false).unwrap();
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
        app.save_current(path.clone(), false).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "b\na\n");
        assert_eq!(std::fs::metadata(&path).unwrap().ino(), inode);
    }
}
