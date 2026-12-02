use super::*;

impl App {
    pub(super) fn close_buffer(&mut self) -> Result<(), String> {
        self.close_document(self.active_document())
    }

    pub(super) fn close_document(&mut self, index: usize) -> Result<(), String> {
        let was_active = index == self.active_document();
        if was_active {
            self.search = None;
        }
        let scratch = if self.documents.len() == 1 {
            Some(Buffer::new(None).map_err(|error| error.to_string())?)
        } else {
            None
        };
        if self.panes.comparison.is_some()
            && self.panes.entries.iter().any(|pane| pane.document == index)
        {
            self.leave_comparison();
        }
        let document = self.documents.remove(index);
        self.discard_pending_save(document.id);
        self.recent.retain(|&id| id != document.id);
        self.modified.retain(|&id| id != document.id);
        if let Some(path) = &document.buffer.path {
            self.lsp.close(path);
        }
        if let Some(scratch) = scratch {
            for pane in &mut self.panes.entries {
                pane.views.clear();
            }
            self.add_document(scratch);
        } else {
            for pane in &mut self.panes.entries {
                pane.views.remove(&document.id);
                if pane.document > index {
                    pane.document -= 1;
                } else if pane.document == index {
                    pane.document = index.min(self.documents.len() - 1);
                }
            }
            if was_active {
                self.restore_selection();
            }
        }
        Ok(())
    }

    pub(super) fn refresh_document_settings(&mut self, index: usize) {
        if let Err(error) = self.documents[index].configure(&self.store, &self.config) {
            self.error(format!("Tree-sitter: {error}"));
        } else {
            self.hint_missing_grammar(index);
        }
    }

    /// Tells the user once per language and session when the buffer's language has a grammar
    /// configured but none installed, and how to install it.
    pub(super) fn hint_missing_grammar(&mut self, index: usize) {
        let document = &self.documents[index];
        if document.syntax.is_some() {
            return;
        }
        let Some((name, rule)) = document.language(&self.config.languages) else {
            return;
        };
        let Some(grammar) = &rule.grammar else {
            return;
        };
        if !self.grammar_hints.insert(name.to_owned()) {
            return;
        }
        self.info(format!(
            "No grammar for {name}: lu --update-grammars {grammar}"
        ));
    }
}
