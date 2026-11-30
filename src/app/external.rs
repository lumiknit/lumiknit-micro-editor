//! Files changed on disk by other programs. The check runs when the terminal gains focus.

use super::App;
use crate::buffer::DiskState;

impl App {
    /// Compares every file buffer with its file. An unmodified buffer whose file changed is
    /// reloaded, and its cursors are kept where they fit. A modified one only gets a warning,
    /// and so does a file that was deleted.
    pub fn check_external_changes(&mut self) {
        for index in 0..self.documents.len() {
            let buffer = &self.documents[index].buffer;
            let Some(path) = buffer.path.clone() else {
                continue;
            };
            let name = path.display().to_string();
            let state = buffer.disk_state();
            let dirty = buffer.dirty();
            match state {
                DiskState::Unchanged => {}
                DiskState::Deleted => self.warning(format!("{name} was deleted on disk")),
                DiskState::Changed if dirty => {
                    self.warning(format!("{name} changed on disk (buffer:reload to discard)"))
                }
                DiskState::Changed => match self.read_buffers_from_disk(Some(index), None) {
                    // Applied directly rather than through `reload_buffers`, so this is the
                    // only notice for the reload.
                    Ok(reloaded) => {
                        self.apply_reloads(reloaded);
                        self.info(format!("Reloaded {name}"));
                    }
                    Err(error) => self.error(error),
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{app::App, buffer::Selection};

    #[test]
    fn auto_reload_posts_one_notice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "one\n").unwrap();
        let mut app = App::for_tests(vec![path.clone()]);
        // A longer text changes the file size, so the change shows even within one timestamp tick.
        std::fs::write(&path, "one two\n").unwrap();

        app.check_external_changes();

        assert_eq!(app.buffer().text().to_string(), "one two\n");
        let texts: Vec<String> = app
            .notices()
            .iter()
            .map(|notice| notice.text.clone())
            .collect();
        // The buffer stores the canonical path, which can differ from the temp dir path (/var).
        let shown = app.buffer().path.clone().unwrap();
        assert_eq!(texts, vec![format!("Reloaded {}", shown.display())]);
    }

    #[test]
    fn auto_reload_keeps_cursor_clean_and_undoable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.txt");
        std::fs::write(&path, "one\n").unwrap();
        let mut app = App::for_tests(vec![path.clone()]);
        app.buffer_mut().set_selections(vec![Selection::cursor(1)]);
        std::fs::write(&path, "one two\n").unwrap();

        app.check_external_changes();

        assert_eq!(app.buffer().selections(), [Selection::cursor(1)]);
        assert!(!app.buffer().dirty());
        // Undo returns to the text from before the reload, which now differs from the file.
        app.buffer_mut().history(false).unwrap();
        assert_eq!(app.buffer().text().to_string(), "one\n");
        assert!(app.buffer().dirty());
    }
}
