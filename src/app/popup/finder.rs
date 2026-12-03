use super::*;

impl App {
    /// The line a finder row's preview centers on: the match of a grep row, or the line typed
    /// after a file in `file:LINE`.
    pub(in crate::app) fn finder_target_line(
        &self,
        goto: Option<GotoInput>,
        row: &Row,
    ) -> Option<usize> {
        match goto? {
            GotoInput::Line { line, .. } => Some(line),
            GotoInput::Grep(_) => self.grep.matches.get(row.index).map(|found| found.line),
            _ => None,
        }
    }

    /// Rows of the finder, reused while the query, the hidden-files toggle, and the sources
    /// they list do not change.
    pub(in crate::app) fn finder_rows(
        &self,
        list: &List,
        finder: &Finder,
        goto: GotoInput,
    ) -> Rc<[Row]> {
        let key = RowsKey {
            query: list.input.text().to_owned(),
            hidden: self.finder_hidden,
            sources: [
                finder.targets.len(),
                finder.symbols.as_ref().map_or(usize::MAX, Vec::len),
                self.grep.matches.len(),
            ],
        };
        list.cached_rows(key, || self.build_finder_rows(finder, goto))
    }

    /// Builds the finder's rows: the files and buffers, the grep hits, the commands, or the
    /// symbols.
    pub(in crate::app) fn build_finder_rows(&self, finder: &Finder, goto: GotoInput) -> Vec<Row> {
        if matches!(goto, GotoInput::Grep(_)) {
            return self.grep_items(finder.root.as_deref());
        }
        if matches!(goto, GotoInput::Line { file: "", .. }) {
            return Vec::new();
        }
        let palette = matches!(goto, GotoInput::Command(_));
        let symbols = matches!(goto, GotoInput::Symbol(_));
        let query = goto.query();
        let items: Vec<String> = if palette {
            commands::all()
                .iter()
                .map(|cmd| format!("{}  {}", cmd.id(), cmd.label()))
                .collect()
        } else if symbols {
            finder
                .symbols
                .iter()
                .flatten()
                .map(|symbol| symbol.label.clone())
                .collect()
        } else {
            finder
                .targets
                .iter()
                .map(|target| self.target_label(finder, target))
                .collect()
        };
        let regex = match goto {
            GotoInput::Regex(pattern) => match regex::Regex::new(pattern) {
                Ok(regex) => Some(regex),
                Err(_) => return Vec::new(),
            },
            _ => None,
        };
        let query = query.to_lowercase();
        let exact_command = palette.then(|| commands::find(query.trim()).ok()).flatten();
        let chars: Vec<char> = query.chars().collect();
        let exact_file = match goto {
            GotoInput::File(file) | GotoInput::Line { file, .. } => Some(file),
            _ => None,
        };
        // Files hidden by the toggle are dropped. Commands and symbols are never hidden.
        let hide_files = !self.finder_hidden && !palette && !symbols;
        let ranked = rank(
            items
                .into_iter()
                .enumerate()
                .filter(|(index, _)| !(hide_files && self.target_hidden(finder, *index))),
            |(index, item)| {
                let score = match &regex {
                    Some(regex) => regex
                        .find(super::super::unmarked_label(item))
                        .map(|hit| hit.start()),
                    None => crate::popup::list::fuzzy_score(item, &chars),
                }?;
                let non_exact = exact_file
                    .is_some_and(|file| item != file && super::super::unmarked_label(item) != file);
                Some((
                    exact_command.is_some_and(|command| commands::all()[*index] != command),
                    non_exact,
                    score,
                ))
            },
        );
        ranked
            .into_iter()
            .map(|(index, text)| Row {
                index,
                text,
                shortcut: palette
                    .then(|| self.shortcut(commands::all()[index], self.buffer().has_selection()))
                    .flatten()
                    .map(str::to_owned),
                path: None,
                kind: match finder.targets.get(index) {
                    Some(GotoTarget::File(_, kind)) if !palette && !symbols => Some(*kind),
                    _ => None,
                },
                location: 0,
            })
            .collect()
    }

    /// Whether a file target is hidden: its path, relative to the root, starts with a dot.
    pub(in crate::app) fn target_hidden(&self, finder: &Finder, index: usize) -> bool {
        let path = match &finder.targets[index] {
            GotoTarget::File(path, _) => Some(path.as_path()),
            GotoTarget::Buffer(buffer) => self.documents[*buffer].buffer.path.as_deref(),
        };
        path.is_some_and(|path| {
            let path = finder
                .root
                .as_deref()
                .and_then(|root| path.strip_prefix(root).ok())
                .unwrap_or(path);
            files::is_hidden(path)
        })
    }

    /// A finder row's text: for an open buffer, its state marker and then the path relative
    /// to the root. Files that are not open have no marker.
    pub(in crate::app) fn target_label(&self, finder: &Finder, target: &GotoTarget) -> String {
        let (path, marker) = match target {
            GotoTarget::Buffer(index) => {
                let buffer = &self.documents[*index].buffer;
                let Some(path) = buffer.path.as_deref() else {
                    return buffer_label(&self.documents[*index]);
                };
                (path, Some(super::super::buffer_marker(buffer)))
            }
            GotoTarget::File(path, _) => (path.as_path(), None),
        };
        let title = finder
            .root
            .as_ref()
            .and_then(|root| path.strip_prefix(root).ok())
            .unwrap_or(path)
            .to_string_lossy();
        match marker {
            Some(marker) => format!("{marker} {title}"),
            None => title.into_owned(),
        }
    }

    /// The preview of a finder row. Grep rows carry their file path. Other rows index the targets.
    pub(in crate::app) fn finder_preview(
        &self,
        list: &List,
        finder: &Finder,
        row: &Row,
        line: Option<usize>,
    ) -> Option<Rc<PreviewText>> {
        let preview = match &row.path {
            Some(path) => Preview::Path(path.clone()),
            None => match finder.targets.get(row.index)? {
                GotoTarget::Buffer(index) => Preview::Buffer(*index),
                GotoTarget::File(path, _) => Preview::Path(path.clone()),
            },
        };
        self.cached_preview(list, &preview, line)
    }

    /// Reads a file for a preview around `line`, or from the top. Binary files and unreadable
    /// files have no text.
    ///
    /// A target line is read with `PREVIEW_CONTEXT` lines on each side of it. When the file
    /// ends before the line, or the scan stops before it, the text is the top of the file. Its
    /// `requested` line still names the target, so the caller does not read the file again.
    pub(in crate::app) fn read_preview(path: &Path, line: Option<usize>) -> Option<PreviewText> {
        if !path.is_file() {
            return None;
        }
        match line {
            Some(line) => {
                let line = line.max(1);
                match read_window(path, line) {
                    Some(text) if text.contains(line) => Some(text),
                    _ => read_head(path, Some(line)),
                }
            }
            None => read_head(path, None),
        }
    }
}
