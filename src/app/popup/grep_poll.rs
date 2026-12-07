use super::*;

impl App {
    /// Grep rows. The file path is shown relative to the workspace root.
    pub(in crate::app) fn grep_items(&self, root: Option<&Path>) -> Vec<Row> {
        self.grep
            .matches
            .iter()
            .enumerate()
            .map(|(index, found)| {
                let shown = root
                    .and_then(|root| found.path.strip_prefix(root).ok())
                    .unwrap_or(&found.path)
                    .display();
                let location = format!("{shown}:{}:", found.line);
                Row {
                    index,
                    text: format!("{location} {}", found.text),
                    shortcut: None,
                    path: Some(found.path.clone()),
                    kind: None,
                    location: location.len(),
                }
            })
            .collect()
    }

    /// Files that grep searches: the finder's files and open buffers, with the same
    /// hidden-file rule as the finder rows.
    pub(in crate::app) fn grep_files(
        &self,
        root: Option<&Path>,
        targets: &[GotoTarget],
    ) -> Vec<PathBuf> {
        targets
            .iter()
            .filter_map(|target| {
                let path = match target {
                    GotoTarget::File(path, _) => path,
                    GotoTarget::Buffer(index) => self.documents[*index].buffer.path.as_ref()?,
                };
                let relative = root
                    .and_then(|root| path.strip_prefix(root).ok())
                    .unwrap_or(path);
                (self.finder_hidden || !files::is_hidden(relative)).then(|| path.clone())
            })
            .collect()
    }

    /// Starts a grep when the finder's query is `/pattern`. Other input does nothing. The
    /// finder keeps the file count of the search, which its total shows.
    pub(in crate::app) fn search_for_finder(&mut self, finder: &Finder, input: &str) {
        let GotoInput::Grep(pattern) = GotoInput::parse(input) else {
            return;
        };
        let files = self.grep_files(finder.root.as_deref(), &finder.targets);
        finder.searched.set(files.len());
        self.grep.search(pattern, files, self.config.settings.grep);
    }

    /// Label for the input row of a grep: the match count over the `total` files searched,
    /// with the search state.
    pub(in crate::app) fn grep_count_label(&self, total: usize) -> String {
        let count = self.grep.matches.len();
        let label = match self.grep.status {
            Status::Searching => format!("searching… {count}"),
            Status::Capped => format!("{count}+"),
            Status::Idle | Status::Done => format!("{count} / {total}"),
        };
        format!("{label} ")
    }

    pub fn grep_error(&self) -> Option<&str> {
        self.grep.error.as_deref()
    }

    /// Whether a background job of the goto palette is running: a grep, a workspace scan, or a
    /// file preview read. The main loop polls often while one runs.
    pub fn grep_active(&self) -> bool {
        self.grep.is_searching() || self.workspace.scanning() || self.previews.borrow().pending()
    }

    /// Takes the results of the goto palette's background jobs: grep hits, a finished workspace
    /// scan, and a read preview. The main loop calls this on each tick. Returns whether anything
    /// changed.
    pub fn poll_grep(&mut self) -> bool {
        let grep = self.grep.poll();
        let workspace = self.poll_workspace_listing();
        let preview = self.previews.get_mut().poll();
        grep | workspace | preview
    }

    /// Applies a finished workspace scan to the open finder, so its file rows fill in. A grep
    /// query searches the new files again. Returns whether the finder changed.
    pub(in crate::app) fn poll_workspace_listing(&mut self) -> bool {
        if !self.workspace.poll() {
            return false;
        }
        let Some(Popup::List(list)) = &self.popup else {
            return false;
        };
        let Body::Finder(finder) = &list.body else {
            return false;
        };
        if finder.root.is_none() {
            return false;
        }
        let input = list.input.text().to_owned();
        let (root, targets) = match self.goto_workspace() {
            Ok(listing) => listing,
            Err(error) => {
                self.error(error);
                return true;
            }
        };
        // The list is rebuilt rather than updated in place. Its cached rows were built from the
        // old targets, and a listing of the same size would not invalidate them. Input and
        // selection carry over.
        if let Some(Popup::List(list)) = self.popup.take() {
            let List {
                title,
                body,
                input: query,
                selected,
                corner,
                ..
            } = list;
            let body = match body {
                Body::Finder(mut finder) => {
                    finder.root = Some(root);
                    finder.targets = targets;
                    self.search_for_finder(&finder, &input);
                    Body::Finder(finder)
                }
                other => other,
            };
            let mut rebuilt = List::new(title, body);
            rebuilt.input = query;
            rebuilt.selected = selected;
            rebuilt.corner = corner;
            self.popup = Some(Popup::List(rebuilt));
        }
        true
    }
}
