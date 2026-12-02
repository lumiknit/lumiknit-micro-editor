use super::*;

impl App {
    pub fn key(&mut self, event: KeyEvent) {
        self.click = None;
        self.drag = None;
        if event.code == KeyCode::Esc && self.pending.is_none() && self.completing() {
            // A selected (previewed) candidate is accepted, as Enter does. With none
            // selected, Esc only closes the list.
            if self.candidate_previewed() {
                self.popup_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            } else {
                self.cancel_completion();
            }
            return;
        }
        // Esc stops a running shell command before any other Esc behavior.
        if event.code == KeyCode::Esc && self.cancel_shell() {
            return;
        }
        if self.search.is_some() {
            self.search_key(event);
            return;
        }
        // A command that waits for a character takes the next key. Any key that is not a
        // character, such as Esc, cancels it.
        if let Some(input) = self.pending_char.take() {
            self.popup = None;
            // ctrl+char counts as the character too, so `ctrl+k ctrl+i ctrl+w` selects a word
            // without releasing ctrl. The case is kept, so ctrl+shift+b is still `B`.
            let ctrl_char = match event.code {
                KeyCode::Char(ch) if event.modifiers.contains(KeyModifiers::CONTROL) => {
                    Some(ch).filter(|ch| !ch.is_control())
                }
                _ => None,
            };
            match text_input_char(&event).or(ctrl_char) {
                Some(ch) => {
                    if let Err(error) = self.finish_char_input(input, ch) {
                        self.error(error);
                    }
                }
                None => self.info("Cancelled"),
            }
            return;
        }
        if let Some(prefix) = self.pending.take() {
            if !self.completing() {
                self.popup = None;
            }
            // Esc cancels the sequence and runs nothing.
            if event.code == KeyCode::Esc {
                return;
            }
            let key = Key::from(event);
            if self.resolve_key(Some(&prefix), key) {
                return;
            }
            self.dismiss_completion();
            self.commands.clear();
            self.warning(format!(
                "Unknown key sequence · {} {}",
                prefix.sequence,
                key.label()
            ));
            return;
        }
        // A hover card closes on the next key, and that key still runs.
        if matches!(
            self.popup,
            Some(Popup::Doc(Doc {
                dismiss: crate::popup::Dismiss::Passthrough,
                ..
            }))
        ) {
            self.popup = None;
        }
        if self.popup.is_some() && !self.completing() {
            self.popup_key(event);
            return;
        }
        if self.resolve_key(None, event.into()) {
            return;
        }
        self.dismiss_completion();
        if let Some(ch) = text_input_char(&event) {
            let limit = self.config.settings.editor.undo_limit;
            self.edit_buffer(|buffer, _| buffer.type_character(ch, limit));
            self.show_completion(Some(ch));
        }
    }

    pub fn mouse_enabled(&self, terminal_supports_mouse: bool) -> bool {
        self.config
            .settings
            .ui
            .mouse
            .enabled
            .unwrap_or(terminal_supports_mouse)
    }

    pub fn cursor_in(&self) -> usize {
        self.config.settings.ui.cursor_in
    }

    pub(super) fn focus_cursor(&mut self) {
        self.active_view().focus_cursor();
        if let Some(comparison) = &mut self.panes.comparison {
            comparison.follow = true;
        }
    }

    pub(super) fn detach_cursor(&mut self) {
        self.active_view().detach_cursor();
        if let Some(comparison) = &mut self.panes.comparison {
            comparison.follow = false;
        }
    }

    pub(super) fn resolve_key(&mut self, prefix: Option<&PendingKey>, key: Key) -> bool {
        let selected = self.buffer().has_selection();
        let Some(next) = self
            .config
            .keymap
            .advance(prefix.map(|pending| &pending.prefix), key)
        else {
            return false;
        };
        let Some(action) = next.action(selected) else {
            return false;
        };
        if let Some(hints) = &action.hints {
            self.buffer_mut().break_group();
            let label = key.label();
            let sequence = prefix.map_or_else(
                || label.clone(),
                |pending| format!("{} {label}", pending.sequence),
            );
            if !self.completing() {
                self.popup = Some(Popup::Keys(Keys {
                    title: format!("Pending key sequence · {sequence}"),
                    hints: Rc::clone(hints),
                }));
            }
            self.pending = Some(PendingKey {
                prefix: next,
                sequence,
            });
        } else {
            self.run_key_commands(action.commands());
        }
        true
    }

    pub(super) fn run_key_commands(&mut self, commands: &[Cmd]) {
        if !self.completion_command(commands) {
            self.dismiss_completion();
            self.run(commands.iter().copied());
        }
    }
}
