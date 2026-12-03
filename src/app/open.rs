use super::*;

impl App {
    pub(super) fn open(&mut self, path: &Path) -> Result<(), String> {
        let path = resolve_path(path)?;
        if path.is_dir() {
            // A folder cannot be a buffer. It opens the explorer rooted there instead.
            if self.popup.is_some() {
                return Err(format!(
                    "{}: close the open picker first to browse this folder",
                    path.display()
                ));
            }
            self.show_explorer(path, false);
            return Ok(());
        }
        if let Some(index) = self.document_index(&path) {
            self.select_document(index);
            return Ok(());
        }
        match Buffer::new(Some(path.clone())) {
            Ok(buffer) => {
                self.install_document(path, buffer);
                Ok(())
            }
            // One encoding picker at a time. A second such file at startup is reported instead.
            Err(error) if crate::buffer::is_not_utf8(&error) && self.popup.is_some() => {
                Err(format!(
                    "{}: not valid UTF-8 (open it alone to choose an encoding)",
                    path.display()
                ))
            }
            Err(error) if crate::buffer::is_not_utf8(&error) => {
                self.ask_encoding(path);
                Ok(())
            }
            Err(error) => Err(read_error(&path, &error)),
        }
    }

    /// Shows the encoding picker for a file that is not valid UTF-8. Picking one opens the
    /// file in it; Esc opens nothing.
    pub(super) fn ask_encoding(&mut self, path: PathBuf) {
        let title = format!("Open {} in encoding", path.display());
        let items = commands::file::encoding_items(move |app: &mut App, encoding| {
            app.open_encoded(path.clone(), encoding)
        });
        self.menu(List::new(title, Body::Fixed(items)));
    }

    /// Opens `path` as text in `encoding`, which the user chose.
    pub(super) fn open_encoded(
        &mut self,
        path: PathBuf,
        encoding: TextEncoding,
    ) -> Result<(), String> {
        let buffer = Buffer::load(Some(path.clone()), encoding.codec)
            .map_err(|error| read_error(&path, &error))?;
        self.install_document(path, buffer);
        Ok(())
    }

    /// Adds a buffer read from `path`, in place of an unnamed empty buffer when that is the only one.
    pub(super) fn install_document(&mut self, path: PathBuf, buffer: Buffer) {
        if self.panes.split.is_none()
            && self.documents.len() == 1
            && self.buffer().path.is_none()
            && !self.buffer().dirty()
        {
            self.documents.clear();
            self.panes = Panes::default();
        }
        self.add_document(buffer);
        let index = self.active_document();
        self.navigation.reopen(self.documents[index].id, &path);
        self.attach_lsp(index);
    }

    /// Reloads the active buffer from disk in `encoding`. A dirty buffer is confirmed first.
    pub(super) fn reopen_with_encoding(&mut self, encoding: TextEncoding) -> Result<(), String> {
        let index = self.active_document();
        if self.documents[index].buffer.dirty() {
            self.pending_encoding = Some(encoding);
            self.popup = Some(Popup::Confirm(Confirm::ReopenEncoding));
            return Ok(());
        }
        self.reload_buffers(Some(index), Some(encoding))
    }

    pub(super) fn add_document(&mut self, buffer: Buffer) {
        let index = self.push_document(buffer);
        self.select_document(index);
        self.refresh_document_settings(index);
        self.refresh_git(index);
    }

    pub(super) fn push_document(&mut self, buffer: Buffer) -> usize {
        let index = self.documents.len();
        self.documents
            .push(Document::new(self.next_document_id, buffer));
        self.next_document_id += 1;
        index
    }
}
