use super::*;

impl App {
    pub(super) fn goto_palette(&mut self, initial: &str) -> Result<(), String> {
        // Files are loaded up front for the finder and for grep.
        let (root, targets) = if initial.is_empty() || initial.starts_with('/') {
            let (root, targets) = self.goto_workspace()?;
            (Some(root), targets)
        } else {
            (None, Vec::new())
        };
        let finder = crate::popup::Finder {
            root,
            targets,
            symbols: None,
            searched: std::cell::Cell::new(0),
        };
        let mut list = List::new(
            "Go to file or buffer · / grep · : line · @ symbol · > command · space path",
            Body::Finder(finder),
        );
        list.input = initial.into();
        if let Body::Finder(finder) = &list.body {
            self.search_for_finder(finder, initial);
        }
        self.popup = Some(Popup::List(list));
        Ok(())
    }

    pub(super) fn goto_workspace(&mut self) -> Result<(PathBuf, Vec<GotoTarget>), String> {
        let (root, files, truncated) = self.workspace.listing(self.finder_hidden)?;
        if truncated {
            self.warning(format!(
                "Workspace listing truncated at {} files",
                files.len()
            ));
        }
        let mut seen: BTreeSet<_> = self
            .documents
            .iter()
            .filter_map(|document| document.buffer.path.clone())
            .collect();
        let targets = (0..self.documents.len())
            .map(GotoTarget::Buffer)
            .chain(
                files
                    .into_iter()
                    .filter(|(path, _)| seen.insert(path.clone()))
                    .map(|(path, kind)| GotoTarget::File(path, kind)),
            )
            .collect();
        Ok((root, targets))
    }
}
