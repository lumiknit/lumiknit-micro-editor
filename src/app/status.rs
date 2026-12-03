use super::*;

impl App {
    pub fn shortcut(&self, command: Cmd, selected: bool) -> Option<&str> {
        self.config.keymap.shortcut(command, selected)
    }

    /// Whether the buffer's indentation is what `languages.default` gives its detected indent.
    pub fn indent_is_default(&self, buffer: &Buffer) -> bool {
        let default = self.config.languages.base_editing().clone().resolve(
            buffer.detected_indentation(),
            self.config.settings.editor.auto_detect_indent,
        );
        buffer.indentation() == default.indent
    }

    pub fn status_items(&self) -> (&[StatusItem], &[StatusItem]) {
        (
            &self.config.settings.ui.status_bar_left,
            &self.config.settings.ui.status_bar_right,
        )
    }
}
