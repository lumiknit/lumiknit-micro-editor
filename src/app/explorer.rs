use super::*;

impl App {
    pub(super) fn explorer(&mut self, save: bool) -> Result<(), String> {
        let root = self
            .buffer()
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .map_or_else(std::env::current_dir, Ok)
            .map_err(|error| error.to_string())?;
        self.show_explorer(root, save);
        Ok(())
    }

    /// Shows the explorer rooted at `root`. `save` picks the save-as variant.
    pub(super) fn show_explorer(&mut self, root: PathBuf, save: bool) {
        let title = if save {
            "Save file as"
        } else {
            "File explorer"
        };
        self.menu(List::new(
            title,
            Body::Explorer(crate::popup::Explorer::new(root, save)),
        ));
    }

    pub(super) fn save_as(&mut self, input: &Path) -> Result<(), String> {
        let path = resolve_path(input)?;
        if self.documents.iter().enumerate().any(|(index, document)| {
            index != self.active_document() && document.buffer.path.as_ref() == Some(&path)
        }) {
            return Err("File is already open in another buffer".into());
        }
        self.save_current(path)
    }
}
