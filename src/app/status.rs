use super::*;

impl App {
    pub fn shortcut(&self, command: Cmd, selected: bool) -> Option<&str> {
        self.config.keymap.shortcut(command, selected)
    }

    /// Whether the buffer's indentation is what its own language settings give it.
    pub fn indent_is_default(&self, buffer: &Buffer) -> bool {
        buffer.indentation() == buffer.configured_indentation()
    }

    pub fn status_items(&self) -> (&[StatusItem], &[StatusItem]) {
        (
            &self.config.settings.ui.status_bar_left,
            &self.config.settings.ui.status_bar_right,
        )
    }
}
