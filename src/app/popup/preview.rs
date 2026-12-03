use super::*;

impl App {
    /// The app's key for a preview: the path or buffer it shows, with the version or the
    /// file stamp that says whether the text changed. `None` when there is nothing to show.
    pub(in crate::app) fn preview_key(&self, preview: &Preview) -> Option<PreviewKey> {
        if let Some(index) = self.open_document(preview) {
            let version = self.documents.get(index)?.buffer.version();
            return Some(PreviewKey::Buffer { index, version });
        }
        let Preview::Path(path) = preview else {
            return None;
        };
        if !path.is_file() {
            return None;
        }
        let meta = std::fs::metadata(path).ok()?;
        Some(PreviewKey::File {
            path: path.clone(),
            modified: meta.modified().ok(),
            len: meta.len(),
        })
    }

    /// The document a preview shows, when it is open: a buffer, or a path open in a buffer.
    pub(in crate::app) fn open_document(&self, preview: &Preview) -> Option<usize> {
        match preview {
            Preview::Buffer(index) => Some(*index),
            Preview::Path(path) => self.document_index(path),
        }
    }

    /// Text of a preview around `line`, or from the top when it is `None`. A file is read on
    /// the preview worker, so this returns `None` until the read finishes. An open buffer is
    /// read here, since its text is in memory, and kept on the list while the buffer does not
    /// change.
    pub(in crate::app) fn cached_preview(
        &self,
        list: &List,
        preview: &Preview,
        line: Option<usize>,
    ) -> Option<Rc<PreviewText>> {
        let key = self.preview_key(preview)?;
        let text = if matches!(key, PreviewKey::File { .. }) {
            self.previews.borrow_mut().text(PreviewJob {
                key: key.clone(),
                line,
            })
        } else {
            list.cached_preview(key.clone(), line, || self.load_preview(preview, line))
        }?;
        // The styles belong to the text, so they are computed once per text and go with it.
        text.styles.get_or_init(|| self.preview_styles(&key, &text));
        Some(text)
    }

    /// The tree-sitter styles of a preview text, by the language of its file or buffer. Empty
    /// when the language has no grammar or the text is too large to highlight.
    pub(in crate::app) fn preview_styles(
        &self,
        key: &PreviewKey,
        text: &PreviewText,
    ) -> LineStyles {
        self.highlight_preview(key, text).unwrap_or_default()
    }

    pub(in crate::app) fn highlight_preview(
        &self,
        key: &PreviewKey,
        text: &PreviewText,
    ) -> Option<LineStyles> {
        if text.text.len() > PREVIEW_HIGHLIGHT_LIMIT {
            return None;
        }
        let languages = &self.config.languages;
        let rule = match key {
            PreviewKey::File { path, .. } => languages.identify(path)?.1,
            PreviewKey::Buffer { index, .. } => self.documents.get(*index)?.language(languages)?.1,
        };
        let grammar = rule.grammar.as_deref()?;
        let loaded = self
            .store
            .load(grammar, rule.highlights.as_deref())
            .ok()??;
        let rope = Rope::from_str(&text.text);
        let mut syntax = Syntax::new(loaded, &rope, 0, &self.config.theme).ok()?;
        let spans = syntax.highlights(&rope, 0..rope.len_lines())?;
        Some(split_lines(&rope, &spans))
    }

    /// Reads the text of a preview: an open buffer's text, or a file's text when it is text.
    pub(in crate::app) fn load_preview(
        &self,
        preview: &Preview,
        line: Option<usize>,
    ) -> Option<PreviewText> {
        if let Some(index) = self.open_document(preview) {
            let text = self.documents.get(index)?.buffer.text();
            return Some(buffer_preview(text, line));
        }
        let Preview::Path(path) = preview else {
            return None;
        };
        Self::read_preview(path, line)
    }
}
