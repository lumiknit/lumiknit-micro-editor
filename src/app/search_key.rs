use super::*;

impl App {
    pub(super) fn search_key(&mut self, event: KeyEvent) {
        let Some(mut search) = self.search.take() else {
            return;
        };
        match event.code {
            KeyCode::Esc => {
                // The marked matches become the selections, or else the current match.
                let selections = search.escape_selections();
                if !selections.is_empty() {
                    self.buffer_mut().set_selections(selections);
                }
                self.focus_cursor();
                self.run([]);
                return;
            }
            KeyCode::Enter if event.modifiers == KeyModifiers::ALT => {
                let selections = search.into_selections();
                if !selections.is_empty() {
                    self.buffer_mut().set_selections(selections);
                }
                self.focus_cursor();
                self.run([]);
                return;
            }
            KeyCode::Enter if event.modifiers.contains(KeyModifiers::SHIFT) => search.advance(true),
            KeyCode::Enter => search.advance(false),
            _ => {
                let bound = self.input_commands(event, search.input.has_selection());
                if bound.is_some_and(|commands| {
                    commands.contains(&const { builtin("edit:select_next_occurrence") })
                }) {
                    search.mark_current();
                    self.search = Some(search);
                    self.focus_cursor();
                    return;
                }
                let keyed = crate::popup::input::run_keys(&mut search.input, bound, &event);
                // Vertical movement steps through the matches.
                for _ in 0..keyed.rows.unsigned_abs() {
                    search.advance(keyed.rows < 0);
                }
                if let Some(text) = keyed.copied {
                    self.clipboard.set(text);
                }
                if keyed.paste {
                    self.search = Some(search);
                    if let Some(text) = self.clipboard.get() {
                        self.paste(&text);
                    }
                    return;
                }
                if keyed.changed {
                    search.refresh(self.buffer());
                }
            }
        }
        self.search = Some(search);
        self.focus_cursor();
    }

    pub(super) fn replace(&mut self, input: &str) -> Result<(), String> {
        let replacements = search::replacements(self.buffer(), input)?;
        let count = replacements.len();
        let limit = self.config.settings.editor.undo_limit;
        self.edit_buffer(|buffer, _| buffer.replace_matches(replacements, limit));
        self.info(format!("{count} replacements"));
        Ok(())
    }
}
