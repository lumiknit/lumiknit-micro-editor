use super::*;

impl App {
    pub fn paste(&mut self, text: &str) {
        self.dismiss_completion();
        if let Some(mut search) = self.search.take() {
            search.input.paste(text);
            search.refresh(self.buffer());
            self.search = Some(search);
            self.focus_cursor();
            return;
        }
        let mut popup = self.popup.take();
        match popup.as_mut() {
            Some(Popup::List(list)) => {
                let previous = list.input.text().to_owned();
                list.input.paste(text);
                let input = list.input.text().to_owned();
                if matches!(list.body, Body::Finder(_)) {
                    self.palette_query_changed(list, &previous, &input);
                }
                list.selected = 0;
            }
            Some(Popup::Prompt(prompt)) => {
                prompt.input.paste(text);
            }
            Some(_) => {}
            None => self.insert_text(text),
        }
        self.popup = popup;
    }

    /// Pastes `text` at every cursor. Text copied from several selections goes to the
    /// cursors one piece each, when there are as many cursors as pieces.
    pub(super) fn insert_text(&mut self, text: &str) {
        let limit = self.config.settings.editor.undo_limit;
        let lines = self
            .clipboard
            .line_pieces_for(text)
            .map(<[String]>::to_vec)
            .filter(|lines| lines.len() == self.buffer().selections().len());
        if let Some(lines) = lines {
            self.edit_buffer(|buffer, _| buffer.insert_line_pieces(&lines, limit));
            return;
        }
        let pieces = self
            .clipboard
            .pieces_for(text)
            .filter(|pieces| pieces.len() == self.buffer().selections().len())
            .map(<[String]>::to_vec);
        match pieces {
            Some(pieces) => self.edit_buffer(|buffer, _| buffer.insert_pieces(&pieces, limit)),
            None => self.edit_buffer(|buffer, _| buffer.type_text(text, Edit::Command, limit)),
        }
    }

    /// Refuses a change to the active pane's text when the pane is read-only. Commands that
    /// edit, save, or open a prompt for either call this before any side effect.
    pub(super) fn require_writable(&self) -> Result<(), String> {
        if self.pane_read_only(self.active_pane()) {
            return Err("Buffer is read-only".into());
        }
        Ok(())
    }

    /// The one place buffer text changes from the active pane. A read-only pane warns and
    /// changes nothing.
    pub(super) fn edit_buffer(
        &mut self,
        edit: impl FnOnce(&mut Buffer, Option<&Syntax>) -> Option<ChangeSet>,
    ) {
        if let Err(message) = self.require_writable() {
            self.warning(message);
            return;
        }
        self.focus_cursor();
        let index = self.active_document();
        self.edit_document(index, edit);
    }

    /// Runs an edit on the document at `index`, then updates everything that follows the
    /// text: jumps, panes, syntax, git, and the language server.
    pub(super) fn edit_document(
        &mut self,
        index: usize,
        edit: impl FnOnce(&mut Buffer, Option<&Syntax>) -> Option<ChangeSet>,
    ) {
        let document = &mut self.documents[index];
        if let Some(change) = edit(&mut document.buffer, document.syntax.as_ref()) {
            // A completion response for the old text would be dropped, so stop waiting for it.
            self.abandon_pending_completion();
            self.clear_warnings();
            let document = &mut self.documents[index];
            self.navigation.apply_change(document.id, &change);
            for pane in &mut self.panes.entries {
                if let Some(state) = pane.views.get_mut(&document.id) {
                    state.viewport.apply_change(&change, &document.buffer);
                    if let Some(selections) = &mut state.selections {
                        for selection in selections {
                            selection.anchor = change.map_offset(selection.anchor);
                            selection.head = change.map_offset(selection.head);
                        }
                    }
                }
            }
            if let Some(comparison) = &mut self.panes.comparison {
                comparison.alignment = None;
            }
            if let Some(syntax) = &mut document.syntax {
                syntax.update(&change, document.buffer.text());
            }
            document.git.shift(&change, document.buffer.text());
            let id = document.id;
            document.last_change = Some(document.buffer.selections()[0].head);
            self.modified.retain(|&other| other != id);
            self.modified.insert(0, id);
            if let Some(path) = &document.buffer.path {
                self.lsp.change(path, &change, document.buffer.text());
            }
            if index == self.active_document()
                && !self.showing_saved(self.active_pane())
                && let Some(search) = &mut self.search
            {
                search.apply_change(&change, &self.documents[index].buffer);
            }
        }
    }
}
