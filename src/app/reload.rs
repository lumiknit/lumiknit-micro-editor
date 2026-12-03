use super::*;

impl App {
    /// Reloads buffers from disk: those that `target` selects, or all when `None`. Each keeps
    /// its encoding unless `encoding` is given.
    pub(super) fn reload_buffers(
        &mut self,
        target: Option<usize>,
        encoding: Option<TextEncoding>,
    ) -> Result<(), String> {
        let reloaded = self.read_buffers_from_disk(target, encoding)?;
        let message = match reloaded.len() {
            0 => "No file buffers to reload".into(),
            1 => "Reloaded 1 buffer".into(),
            count => format!("Reloaded {count} buffers"),
        };
        self.info(message);
        self.apply_reloads(reloaded);
        Ok(())
    }

    /// Brings each document up to date with its freshly read buffer. When the encoding is the
    /// same, the text is adopted in place: undo history, cursors and views stay, and the language
    /// server gets a change instead of a close and open. Otherwise the document is replaced.
    pub(super) fn apply_reloads(&mut self, reloaded: Vec<(usize, Buffer)>) {
        let limit = self.config.settings.editor.undo_limit;
        let mut replaced = Vec::new();
        // The selections of each replaced document, which start over at 0 otherwise.
        let mut kept = Vec::new();
        for (index, fresh) in reloaded {
            if fresh.encoding() != self.documents[index].buffer.encoding() {
                kept.push((index, self.documents[index].buffer.selections().to_vec()));
                replaced.push((index, fresh));
                continue;
            }
            let id = self.documents[index].id;
            self.discard_pending_save(id);
            let mut fresh = Some(fresh);
            self.edit_document(index, |buffer, _| {
                fresh
                    .take()
                    .and_then(|fresh| buffer.adopt_disk_text(fresh, limit))
            });
            self.documents[index].apply_editing(
                &self.config.languages,
                self.config.settings.editor.auto_detect_indent,
            );
            self.refresh_git(index);
            self.update_saved_comparison(index);
        }
        self.replace_documents(replaced);
        // The kept selections are clamped to the new text.
        for (index, selections) in kept {
            let len = self.documents[index].buffer.text().len_chars();
            let clamped = selections
                .into_iter()
                .map(|selection| Selection {
                    anchor: selection.anchor.min(len),
                    head: selection.head.min(len),
                })
                .collect();
            self.documents[index].buffer.set_selections(clamped);
        }
    }

    /// Reads the file of each buffer that `target` selects (all when `None`). Documents are not
    /// touched. Each keeps its encoding unless `encoding` is given.
    pub(super) fn read_buffers_from_disk(
        &self,
        target: Option<usize>,
        encoding: Option<TextEncoding>,
    ) -> Result<Vec<(usize, Buffer)>, String> {
        let mut reloaded = Vec::new();
        for (index, document) in self.documents.iter().enumerate() {
            if target.is_some_and(|target| target != index) {
                continue;
            }
            if let Some(path) = &document.buffer.path {
                let encoding = encoding.unwrap_or(document.buffer.encoding());
                let buffer = Buffer::reload(path, encoding.codec)
                    .map_err(|error| read_error(path, &error))?;
                reloaded.push((index, buffer));
            }
        }
        Ok(reloaded)
    }

    /// Replaces each document with its freshly read buffer. Views are dropped, so the undo
    /// history, cursors and scroll positions of those documents are lost.
    pub(super) fn replace_documents(&mut self, reloaded: Vec<(usize, Buffer)>) {
        for (index, mut buffer) in reloaded {
            buffer.advance_version_from(&self.documents[index].buffer);
            let id = self.documents[index].id;
            self.discard_pending_save(id);
            if let Some(path) = buffer.path.as_ref() {
                self.lsp.close(path);
            }
            let chosen_language = self.documents[index].chosen_language.clone();
            self.documents[index] = Document::new(id, buffer);
            self.documents[index].chosen_language = chosen_language;
            for pane in &mut self.panes.entries {
                pane.views.remove(&id);
            }
            if let Some(comparison) = &mut self.panes.comparison {
                comparison.alignment = None;
            }
            if let Err(error) = self.documents[index].configure(&self.store, &self.config) {
                self.error(format!("Tree-sitter: {error}"));
            }
            self.refresh_git(index);
            self.update_saved_comparison(index);
            self.attach_lsp(index);
        }
    }
}
