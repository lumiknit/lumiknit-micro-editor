//! The app's side of popups. The popup modules own their state and keys. This file opens
//! popups, fills in the parts that need app state (the finder's rows, previews, and the
//! messages), and acts on the outcomes.

use super::grep::Status;
use super::worker::{LazyWorker, Unavailable, recv_batch};
use super::{App, buffer_label, lsp, resolve_path};
use super::{commands, commands::Cmd, files};
use crate::popup::{
    Answer, Body, Confirm, Finder, GotoInput, GotoTarget, Item, List, Outcome, Popup, Preview,
    Prompt, PromptKind, Row,
    list::{LineStyles, PreviewKey, PreviewText, RowsKey, rank},
    render::{ListView, PreviewView},
};
use crate::syntax::{Highlight, Syntax};
use crossterm::event::KeyEvent;
use ropey::Rope;
use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc,
};

/// Largest preview read of a whole file from the top, in bytes.
const PREVIEW_LIMIT: usize = 32 * 1024;
/// Lines kept on each side of a preview's target line. A pane is centered on the target, so
/// this must cover half the pane's height.
const PREVIEW_CONTEXT: usize = 256;
/// Largest text kept around a target line, in bytes.
const PREVIEW_WINDOW_LIMIT: usize = 1024 * 1024;
/// Largest read to find a target line in a file, in bytes.
const PREVIEW_SCAN_LIMIT: u64 = 16 * 1024 * 1024;
/// Largest preview text that is highlighted, in bytes. A larger one is drawn plain.
const PREVIEW_HIGHLIGHT_LIMIT: usize = 256 * 1024;

/// One file read for a preview: the file and the line to read around, if any.
#[derive(Clone, PartialEq, Eq)]
struct PreviewJob {
    key: PreviewKey,
    line: Option<usize>,
}

/// File previews of the popups. Reads run on a worker thread, so a preview is not ready on
/// the frame that asks for it. `last` is the last read that finished, with the file it was
/// read from, and `pending` is the read that is queued. The app keeps this in a `RefCell`,
/// since rendering only has `&self`.
#[derive(Default)]
pub(super) struct FilePreviews {
    /// Starts the read thread on the first read. A result is the job it was read for and the
    /// text, or `None` for a binary or unreadable file.
    worker: Option<LazyWorker<PreviewJob, (PreviewJob, Option<PreviewText>)>>,
    last: Option<(PreviewKey, Option<Rc<PreviewText>>)>,
    pending: Option<PreviewJob>,
}

impl FilePreviews {
    /// The text of a file preview, without blocking. Returns the last read when it is of the
    /// same file and covers the job's line, and `None` while the read of `job` is queued.
    fn text(&mut self, job: PreviewJob) -> Option<Rc<PreviewText>> {
        if let Some((key, text)) = &self.last
            && *key == job.key
            && text.as_ref().is_none_or(|text| text.covers(job.line))
        {
            return text.clone();
        }
        if self.pending.as_ref() == Some(&job) {
            return None;
        }
        let worker = self
            .worker
            .get_or_insert_with(|| LazyWorker::new("preview", run_preview_reads));
        match worker.submit(job.clone()) {
            Ok(()) => {
                self.pending = Some(job);
                None
            }
            // No worker thread can run, so the read happens here.
            Err(Unavailable) => {
                let text = read_job(&job).map(Rc::new);
                self.last = Some((job.key, text.clone()));
                text
            }
        }
    }

    /// Takes the preview reads that finished. Returns whether one did.
    fn poll(&mut self) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        let finished: Vec<(PreviewJob, Option<PreviewText>)> = worker.results.try_iter().collect();
        if finished.is_empty() {
            return false;
        }
        for (job, text) in finished {
            if self.pending.as_ref() == Some(&job) {
                self.pending = None;
            }
            self.last = Some((job.key, text.map(Rc::new)));
        }
        true
    }

    /// Whether a file preview read is queued.
    fn pending(&self) -> bool {
        self.pending.is_some()
    }
}

/// Runs queued preview reads. Of a batch only the newest is read.
fn run_preview_reads(
    jobs: mpsc::Receiver<PreviewJob>,
    results: mpsc::Sender<(PreviewJob, Option<PreviewText>)>,
) {
    while let Some(mut batch) = recv_batch(&jobs) {
        let Some(job) = batch.pop() else {
            continue;
        };
        let text = read_job(&job);
        if results.send((job, text)).is_err() {
            break;
        }
    }
}

/// The text of a file preview job. Buffers are never read from disk.
fn read_job(job: &PreviewJob) -> Option<PreviewText> {
    match &job.key {
        PreviewKey::File { path, .. } => App::read_preview(path, job.line),
        PreviewKey::Buffer { .. } => None,
    }
}

/// Splits highlights over the whole text into the runs of each line, with char ranges within
/// the line. A highlight across lines is cut at each line's end.
fn split_lines(text: &Rope, spans: &[Highlight]) -> LineStyles {
    let mut lines: LineStyles = vec![Vec::new(); text.len_lines()];
    for span in spans {
        if span.range.is_empty() || span.range.end > text.len_chars() {
            continue;
        }
        let first = text.char_to_line(span.range.start);
        let last = text.char_to_line(span.range.end - 1);
        for line in first..=last {
            let line_start = text.line_to_char(line);
            let line_end = line_start + text.line(line).len_chars();
            let start = span.range.start.max(line_start);
            let end = span.range.end.min(line_end);
            if start < end {
                lines[line].push((start - line_start..end - line_start, span.style));
            }
        }
    }
    lines
}

/// The top of a file, up to `PREVIEW_LIMIT` bytes. Binary and non-UTF-8 files have no text.
fn read_head(path: &Path, requested: Option<usize>) -> Option<PreviewText> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(PREVIEW_LIMIT as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.contains(&0) {
        return None;
    }
    let text = match std::str::from_utf8(&bytes) {
        Ok(text) => text.to_owned(),
        Err(error) if error.error_len().is_none() => {
            String::from_utf8_lossy(&bytes[..error.valid_up_to()]).into_owned()
        }
        Err(_) => return None,
    };
    Some(PreviewText::new(text, 1, requested))
}

/// The lines around source line `target` of a file: `PREVIEW_CONTEXT` lines on each side. The
/// scan reads at most `PREVIEW_SCAN_LIMIT` bytes, and the text holds at most
/// `PREVIEW_WINDOW_LIMIT` bytes. The text may stop short of `target`, which the caller checks.
/// `None` for a binary or non-UTF-8 file, or an unreadable one.
fn read_window(path: &Path, target: usize) -> Option<PreviewText> {
    use std::io::{BufRead, BufReader, Read};
    let file = std::fs::File::open(path).ok()?;
    let mut reader = BufReader::new(file.take(PREVIEW_SCAN_LIMIT));
    let first = target.saturating_sub(PREVIEW_CONTEXT).max(1);
    let last = target.saturating_add(PREVIEW_CONTEXT);
    let mut text = String::new();
    let mut number = 0;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf).ok()? == 0 {
            break;
        }
        // The scan limit cut this line short, so it is not read.
        if !buf.ends_with(b"\n") && reader.get_ref().limit() == 0 {
            break;
        }
        number += 1;
        if buf.contains(&0) {
            return None;
        }
        if number < first {
            continue;
        }
        if number > last || text.len() + buf.len() > PREVIEW_WINDOW_LIMIT {
            break;
        }
        let line = std::str::from_utf8(&buf).ok()?;
        text.push_str(line.trim_end_matches(['\n', '\r']));
        text.push('\n');
    }
    Some(PreviewText::new(text, first, Some(target)))
}

/// The text of an open buffer around `line`, or from its top when there is no line or the
/// line is past the end. The window is the same as a file's: `PREVIEW_CONTEXT` lines on each
/// side of the line.
fn buffer_preview(text: &Rope, line: Option<usize>) -> PreviewText {
    let total = text.len_lines();
    if let Some(target) = line
        .map(|line| line.max(1))
        .filter(|target| *target <= total)
    {
        let first = target.saturating_sub(PREVIEW_CONTEXT).max(1);
        let end = (target + PREVIEW_CONTEXT).min(total);
        let start = text.line_to_char(first - 1);
        let end = text.line_to_char(end).min(start + PREVIEW_WINDOW_LIMIT);
        let window = text.slice(start..end).to_string();
        return PreviewText::new(window, first, Some(target));
    }
    let end = text.len_chars().min(PREVIEW_LIMIT);
    PreviewText::new(text.slice(..end).to_string(), 1, line)
}

impl App {
    pub(super) fn menu(&mut self, list: List) {
        self.popup = Some(Popup::List(list));
    }

    /// A list of fixed choices, such as code actions.
    pub(super) fn choice(&mut self, title: &str, items: Vec<Item>) {
        self.menu(List::new(title, Body::Fixed(items)));
    }

    pub(super) fn prompt(&mut self, kind: PromptKind) {
        self.popup = Some(Popup::Prompt(Prompt::new(kind)));
    }

    pub(super) fn scroll_popup(&mut self, up: bool, steps: usize) {
        if steps == 0 || self.select_completion(up, steps) {
            return;
        }
        let len = match &self.popup {
            Some(Popup::List(list)) => self.list_rows(list).len(),
            _ => return,
        };
        if let Some(Popup::List(list)) = &mut self.popup {
            list.scroll(up, steps, len);
        }
    }

    /// The rows of a list as the app would draw them now.
    fn list_rows(&self, list: &List) -> Rc<[Row]> {
        match &list.body {
            Body::Finder(finder) => {
                self.finder_rows(list, finder, GotoInput::parse(list.input.text()))
            }
            _ => list.rows(self.finder_hidden),
        }
    }

    /// Everything the list frame needs, computed from the app's state.
    pub fn list_view<'a>(&self, list: &'a List) -> ListView<'a> {
        let query = list.input.text();
        let goto = match &list.body {
            Body::Finder(_) => Some(GotoInput::parse(query)),
            _ => None,
        };
        let finder = match &list.body {
            Body::Explorer(_) => true,
            _ => goto.is_some_and(GotoInput::is_file_query),
        };
        let (rows, explorer_total): (Rc<[Row]>, Option<usize>) = match (&list.body, goto) {
            (Body::Finder(found), Some(goto)) => (self.finder_rows(list, found, goto), None),
            (Body::Explorer(explorer), _) => {
                let (rows, total) = explorer.rows_with_total(query, self.finder_hidden);
                (Rc::from(rows), Some(total))
            }
            _ => (self.list_rows(list), None),
        };
        let title = match goto {
            Some(GotoInput::Command(_)) => "Command palette".to_owned(),
            Some(GotoInput::Symbol(_)) => "Document symbols".to_owned(),
            Some(GotoInput::Line { file: "", .. }) => "Go to line".to_owned(),
            Some(GotoInput::Line { .. }) => "Go to file and line".to_owned(),
            _ => list.title.clone(),
        };
        // How many rows the query could match, for the `matched / total` count.
        let total = match (&list.body, goto) {
            (Body::Finder(found), Some(goto)) => Some(match goto {
                GotoInput::Command(_) => commands::all().len(),
                GotoInput::Symbol(_) => found.symbols.iter().flatten().count(),
                GotoInput::Grep(_) => found.searched.get(),
                _ => found.targets.len(),
            }),
            _ => explorer_total,
        };
        let count = match (goto, total) {
            (Some(GotoInput::Grep(_)), Some(total)) => Some(self.grep_count_label(total)),
            (Some(GotoInput::Line { file: "", .. }), _) => None,
            (_, Some(total)) if finder => Some(format!("{} / {total} ", rows.len())),
            _ => None,
        };
        let quiet = matches!(
            goto,
            Some(GotoInput::Line { file: "", .. } | GotoInput::Grep(""))
        );
        let empty = (rows.is_empty() && !quiet).then(|| match goto {
            Some(GotoInput::Regex(pattern)) if regex::Regex::new(pattern).is_err() => {
                " Invalid regex".to_owned()
            }
            Some(GotoInput::Grep(_)) => match self.grep_error() {
                Some(error) => format!(" Invalid regex: {error}"),
                None if self.grep_active() => " Searching…".to_owned(),
                None => " No matches".to_owned(),
            },
            _ => " No matches".to_owned(),
        });
        let footer = finder.then(|| {
            format!(
                "hidden: {} · ctrl+.",
                if self.finder_hidden { "on" } else { "off" }
            )
        });
        let selected = list.selected.min(rows.len().saturating_sub(1));
        // Finders, explorers, and choices with previews use the wide layout, which draws
        // the preview beside the rows when there is room. A corner list never does.
        let fixed_preview = match &list.body {
            Body::Fixed(items) => rows
                .get(selected)
                .and_then(|row| items.get(row.index))
                .and_then(|item| item.preview.as_ref()),
            _ => None,
        };
        let has_previews = matches!(&list.body, Body::Fixed(items) if items.iter().any(|item| item.preview.is_some()));
        let wide = !list.corner && (finder || has_previews);
        let preview = if !wide {
            None
        } else {
            match &list.body {
                Body::Finder(found) => rows.get(selected).and_then(|row| {
                    let target = self.finder_target_line(goto, row);
                    self.finder_preview(list, found, row, target)
                        .map(|text| PreviewView { text, target })
                }),
                Body::Explorer(_) => rows
                    .get(selected)
                    .and_then(|row| row.path.as_ref())
                    .and_then(|path| self.cached_preview(list, &Preview::Path(path.clone()), None))
                    .map(|text| PreviewView { text, target: None }),
                Body::Fixed(_) => fixed_preview
                    .and_then(|preview| self.cached_preview(list, preview, None))
                    .map(|text| PreviewView { text, target: None }),
                _ => None,
            }
        };
        ListView {
            title,
            input: &list.input,
            count,
            rows,
            selected,
            empty,
            footer,
            preview,
            preview_wrap: self.config.settings.finder.preview_wrap,
            finder,
            wide,
            corner: list.corner.then_some(56),
        }
    }

    /// The app's key for a preview: the path or buffer it shows, with the version or the
    /// file stamp that says whether the text changed. `None` when there is nothing to show.
    fn preview_key(&self, preview: &Preview) -> Option<PreviewKey> {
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
    fn open_document(&self, preview: &Preview) -> Option<usize> {
        match preview {
            Preview::Buffer(index) => Some(*index),
            Preview::Path(path) => self.document_index(path),
        }
    }

    /// Text of a preview around `line`, or from the top when it is `None`. A file is read on
    /// the preview worker, so this returns `None` until the read finishes. An open buffer is
    /// read here, since its text is in memory, and kept on the list while the buffer does not
    /// change.
    fn cached_preview(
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
    fn preview_styles(&self, key: &PreviewKey, text: &PreviewText) -> LineStyles {
        self.highlight_preview(key, text).unwrap_or_default()
    }

    fn highlight_preview(&self, key: &PreviewKey, text: &PreviewText) -> Option<LineStyles> {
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
    fn load_preview(&self, preview: &Preview, line: Option<usize>) -> Option<PreviewText> {
        if let Some(index) = self.open_document(preview) {
            let text = self.documents.get(index)?.buffer.text();
            return Some(buffer_preview(text, line));
        }
        let Preview::Path(path) = preview else {
            return None;
        };
        Self::read_preview(path, line)
    }

    /// The line a finder row's preview centers on: the match of a grep row, or the line typed
    /// after a file in `file:LINE`.
    fn finder_target_line(&self, goto: Option<GotoInput>, row: &Row) -> Option<usize> {
        match goto? {
            GotoInput::Line { line, .. } => Some(line),
            GotoInput::Grep(_) => self.grep.matches.get(row.index).map(|found| found.line),
            _ => None,
        }
    }

    /// Rows of the finder, reused while the query, the hidden-files toggle, and the sources
    /// they list do not change.
    fn finder_rows(&self, list: &List, finder: &Finder, goto: GotoInput) -> Rc<[Row]> {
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
    fn build_finder_rows(&self, finder: &Finder, goto: GotoInput) -> Vec<Row> {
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
                        .find(super::unmarked_label(item))
                        .map(|hit| hit.start()),
                    None => crate::popup::list::fuzzy_score(item, &chars),
                }?;
                let non_exact = exact_file
                    .is_some_and(|file| item != file && super::unmarked_label(item) != file);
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
    fn target_hidden(&self, finder: &Finder, index: usize) -> bool {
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
    fn target_label(&self, finder: &Finder, target: &GotoTarget) -> String {
        let (path, marker) = match target {
            GotoTarget::Buffer(index) => {
                let buffer = &self.documents[*index].buffer;
                let Some(path) = buffer.path.as_deref() else {
                    return buffer_label(&self.documents[*index]);
                };
                (path, Some(super::buffer_marker(buffer)))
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
    fn finder_preview(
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
    fn read_preview(path: &Path, line: Option<usize>) -> Option<PreviewText> {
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

    /// Grep rows. The file path is shown relative to the workspace root.
    fn grep_items(&self, root: Option<&Path>) -> Vec<Row> {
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
    fn grep_files(&self, root: Option<&Path>, targets: &[GotoTarget]) -> Vec<PathBuf> {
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
    pub(super) fn search_for_finder(&mut self, finder: &Finder, input: &str) {
        let GotoInput::Grep(pattern) = GotoInput::parse(input) else {
            return;
        };
        let files = self.grep_files(finder.root.as_deref(), &finder.targets);
        finder.searched.set(files.len());
        self.grep.search(pattern, files);
    }

    /// Label for the input row of a grep: the match count over the `total` files searched,
    /// with the search state.
    fn grep_count_label(&self, total: usize) -> String {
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
    fn poll_workspace_listing(&mut self) -> bool {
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

    /// The commands the keymap binds to `event` in a text input, such as a popup's query or
    /// the search bar. `None` when the key is unbound. `selected` is whether the input has a
    /// selection, which picks the binding for that case.
    pub(super) fn input_commands(&self, event: KeyEvent, selected: bool) -> Option<&[Cmd]> {
        self.config.keymap.input_commands(event.into(), selected)
    }

    /// A key for the open popup. The keymap turns the key into commands, which the popup
    /// applies to its input or uses as it likes. The popup decides what the key means, and
    /// the app acts on the outcome.
    pub(super) fn popup_key(&mut self, event: KeyEvent) {
        let Some(mut popup) = self.popup.take() else {
            return;
        };
        let (rows, bound) = match &popup {
            Popup::List(list) => (
                self.list_rows(list),
                self.input_commands(event, list.input.has_selection()),
            ),
            Popup::Prompt(prompt) => (
                Rc::from(Vec::new()),
                self.input_commands(event, prompt.input.has_selection()),
            ),
            _ => (Rc::from(Vec::new()), None),
        };
        let outcome = popup.key(event, bound, &rows);
        self.popup_outcome(popup, outcome);
    }

    /// A click on row `index` of the open list.
    pub(super) fn popup_click(&mut self, index: usize) {
        let Some(mut popup) = self.popup.take() else {
            return;
        };
        let outcome = match &mut popup {
            Popup::List(list) => {
                let rows = self.list_rows(list);
                list.click(index, &rows)
            }
            _ => Outcome::None,
        };
        self.popup_outcome(popup, outcome);
        // A click that only moves the selection previews that candidate.
        self.preview_completion();
    }

    /// Acts on what the popup asked for. `popup` is the popup that answered. It is put back
    /// when the action keeps it open.
    fn popup_outcome(&mut self, mut popup: Popup, outcome: Outcome) {
        match outcome {
            Outcome::None => self.popup = Some(popup),
            Outcome::Close => {
                self.grep.cancel();
                self.commands.clear();
            }
            Outcome::Done => self.run([]),
            Outcome::Passthrough(event) => self.key(event),
            Outcome::Copy(text) => {
                self.clipboard.set(text);
                self.popup = Some(popup);
            }
            Outcome::Edited { previous, copied } => {
                if let Some(text) = copied {
                    self.clipboard.set(text);
                }
                if let Popup::List(list) = &mut popup {
                    let input = list.input.text().to_owned();
                    let finder = matches!(list.body, Body::Finder(_));
                    if finder {
                        self.palette_query_changed(list, &previous, &input);
                    }
                    let same = finder
                        && GotoInput::parse(&previous).same_results(GotoInput::parse(&input));
                    if !same {
                        list.selected = 0;
                    }
                }
                self.popup = Some(popup);
            }
            Outcome::ToggleHidden => {
                self.finder_hidden = !self.finder_hidden;
                if let Popup::List(list) = &mut popup {
                    if let Body::Finder(finder) = &mut list.body {
                        self.load_workspace(finder);
                        self.search_for_finder(finder, list.input.text());
                    }
                    list.selected = 0;
                }
                self.popup = Some(popup);
            }
            Outcome::Paste => {
                self.popup = Some(popup);
                if let Some(text) = self.clipboard.get() {
                    self.paste(&text);
                }
            }
            Outcome::Accept(index) => self.accept(popup, index),
            Outcome::Submit => self.submit(popup),
            Outcome::Answer(answer) => self.answer(popup, answer),
            Outcome::Error(error) => {
                self.error(error);
                self.popup = Some(popup);
            }
        }
    }

    /// Enter on a row. The row's action runs. The popup stays open when the action fails or
    /// when there is nothing to act on.
    fn accept(&mut self, mut popup: Popup, index: Option<usize>) {
        let Popup::List(list) = &mut popup else {
            self.popup = Some(popup);
            return;
        };
        let input = list.input.text().to_owned();
        // `None` keeps the popup open without a message. `Some` runs the action's result.
        let result: Option<Result<(), String>> = match &mut list.body {
            Body::Completion(completion) => index.map(|index| {
                self.accept_candidate(completion, index, true);
                Ok(())
            }),
            Body::Explorer(explorer) => {
                let row_path = explorer
                    .rows(&input, self.finder_hidden)
                    .into_iter()
                    .find(|row| Some(row.index) == index)
                    .and_then(|row| row.path);
                row_path.map(|path| {
                    if explorer.save {
                        self.save_as(&path)
                    } else {
                        self.open_file(&path, None)
                    }
                })
            }
            Body::Finder(finder) => match self.accept_finder(finder, &input, index) {
                Ok(true) => Some(Ok(())),
                Ok(false) => None,
                Err(error) => Some(Err(error)),
            },
            Body::Fixed(items) => index
                .and_then(|index| items.get(index))
                .map(|item| (item.action)(self)),
        };
        match result {
            Some(result) => self.finish_popup(popup, result),
            None => self.popup = Some(popup),
        }
    }

    /// Runs the queued commands once an action succeeds. A failed action shows its error and
    /// puts `popup` back, so the user can change the input and try again.
    fn finish_popup(&mut self, popup: Popup, result: Result<(), String>) {
        match result {
            Ok(()) => self.run([]),
            Err(error) => {
                self.error(error);
                self.popup = Some(popup);
            }
        }
    }

    /// Enter in the finder. The query says what the row is: a file, a line, a grep hit, a
    /// command, or a symbol. `Ok(true)` closes the finder and carries on.
    fn accept_finder(
        &mut self,
        finder: &Finder,
        input: &str,
        index: Option<usize>,
    ) -> Result<bool, String> {
        let root = finder.root.as_deref().unwrap_or(Path::new("."));
        let targets = &finder.targets;
        match GotoInput::parse(input) {
            GotoInput::Command(_) => {
                if let Some(index) = index {
                    self.run([commands::all()[index]]);
                    return Ok(true);
                }
                Ok(false)
            }
            GotoInput::File(file) => self.goto_target(root, targets, index, file, None),
            GotoInput::Regex(_) => self.goto_target(root, targets, index, "", None),
            GotoInput::Grep(_) => {
                let hit = index
                    .and_then(|index| self.grep.matches.get(index))
                    .map(|found| (found.path.clone(), found.line, found.column));
                match hit {
                    Some((path, line, column)) => self.open_file(&path, Some(line)).map(|()| {
                        self.jump_to_line_col(line, column);
                        true
                    }),
                    None => Ok(false),
                }
            }
            GotoInput::Symbol(_) => {
                if let Some(symbol) = index.and_then(|index| finder.symbols.as_ref()?.get(index)) {
                    self.jump_to_definition(&symbol.target).map(|()| true)
                } else {
                    Ok(false)
                }
            }
            GotoInput::Line { file, line, column } => self
                .goto_target(root, targets, index, file, Some(line))
                .inspect(|found| {
                    if *found && let Some(column) = column {
                        self.jump_to_line_col(line, column);
                    }
                }),
        }
    }

    /// Puts the cursor at `line` and `column` (1-based) and scrolls it into view.
    fn jump_to_line_col(&mut self, line: usize, column: usize) {
        self.buffer_mut().move_to_position(line, column);
        self.focus_cursor();
    }

    /// Opens the picked target, or the typed file. `Ok(false)` when there is nothing to open.
    fn goto_target(
        &mut self,
        root: &Path,
        targets: &[GotoTarget],
        selected: Option<usize>,
        file: &str,
        line: Option<usize>,
    ) -> Result<bool, String> {
        if let Some(index) = selected {
            match &targets[index] {
                GotoTarget::Buffer(index) => self.switch_buffer(*index, line),
                GotoTarget::File(path, _) => self.open_file(path, line)?,
            }
        } else if !file.is_empty() {
            let path = Path::new(file);
            let path = if path.is_absolute() || path.starts_with("~") {
                resolve_path(path)?
            } else {
                resolve_path(&root.join(path))?
            };
            // A missing file opens as an empty buffer with that path. It is written on save.
            if path.is_dir() {
                return Err(format!("{} is a folder", path.display()));
            }
            self.open_file(&path, line)?;
        } else if line.is_some() {
            self.finish_jump(self.location(), line);
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    /// Enter in a prompt. A failed submit keeps the prompt open, except for rename, which
    /// closes it with a warning.
    fn submit(&mut self, popup: Popup) {
        let Popup::Prompt(prompt) = popup else {
            self.popup = Some(popup);
            return;
        };
        let result = match &prompt.kind {
            PromptKind::Replace => self.replace(prompt.input.text()),
            PromptKind::Rename => match self.rename_symbol(prompt.input.text()) {
                Ok(()) => Ok(()),
                // Unsupported servers and bad names are warnings, and the prompt closes.
                Err(error) => {
                    self.warning(error);
                    self.commands.clear();
                    return;
                }
            },
            PromptKind::Shell(options) => {
                let cmd = prompt.input.text().trim().to_owned();
                if cmd.is_empty() {
                    Err("Enter a shell command".into())
                } else {
                    self.start_shell(cmd.clone(), cmd, options.clone())
                }
            }
            PromptKind::GotoLine => self.goto_line_input(prompt.input.text()),
            PromptKind::GotoColumn => self.goto_column_input(prompt.input.text()),
        };
        self.finish_popup(Popup::Prompt(prompt), result);
    }

    /// An answer to a confirm dialog.
    fn answer(&mut self, popup: Popup, answer: Answer) {
        let Popup::Confirm(kind) = popup else {
            self.popup = Some(popup);
            return;
        };
        match answer {
            Answer::Save => {
                let result = match kind {
                    Confirm::Quit => self.save_all_and_quit(),
                    Confirm::CloseBuffer => self.save_and_close(),
                    _ => {
                        self.popup = Some(Popup::Confirm(kind));
                        return;
                    }
                };
                self.finish_popup(Popup::Confirm(kind), result);
            }
            Answer::Yes => {
                if let Err(error) = self.confirm(kind) {
                    self.error(error);
                    self.commands.clear();
                } else {
                    self.run([]);
                }
            }
            Answer::No => self.commands.clear(),
        }
    }

    /// Loads the workspace's files into the finder: the folder they are shown relative to,
    /// and the files. An error is shown and the finder keeps what it had.
    fn load_workspace(&mut self, finder: &mut Finder) {
        match self.goto_workspace() {
            Ok((folder, files)) => {
                finder.root = Some(folder);
                finder.targets = files;
            }
            Err(error) => self.error(error),
        }
    }

    /// Runs when the query of the open finder changed. Starts the symbol request, loads the
    /// workspace the first time a file query needs it, and starts a grep.
    pub(super) fn palette_query_changed(&mut self, list: &mut List, previous: &str, input: &str) {
        let Body::Finder(finder) = &mut list.body else {
            return;
        };
        match GotoInput::parse(input) {
            GotoInput::Symbol(_) if !previous.starts_with('@') && finder.symbols.is_none() => {
                let result = self
                    .require_path()
                    .and_then(|path| self.lsp.document_symbols(&path));
                match result {
                    Ok(()) => self.info("Loading document symbols…"),
                    Err(error) => self.error(error),
                }
            }
            GotoInput::File(_)
            | GotoInput::Regex(_)
            | GotoInput::Grep(_)
            | GotoInput::Line { .. }
                if finder.root.is_none() && !input.starts_with(':') =>
            {
                self.load_workspace(finder);
            }
            _ => {}
        }
        self.search_for_finder(finder, input);
    }

    /// Lists the places a "go to" request found. Picking one jumps there.
    pub(super) fn definitions_menu(&mut self, kind: lsp::Jump, targets: Vec<lsp::Target>) {
        let title = match kind {
            lsp::Jump::Definition => "Definitions",
            lsp::Jump::Declaration => "Declarations",
            lsp::Jump::TypeDefinition => "Type Definitions",
            lsp::Jump::Implementation => "Implementations",
        };
        let items = targets
            .into_iter()
            .map(|target| Item {
                label: format!("{}:{}", target.path.display(), target.position.line + 1),
                detail: None,
                kind: None,
                preview: Some(Preview::Path(target.path.clone())),
                action: Box::new(move |app: &mut App| app.jump_to_definition(&target)),
            })
            .collect();
        self.choice(title, items);
    }

    /// Lists the diagnostics of the buffer. Picking one moves the cursor to it.
    pub(super) fn diagnostics_menu(&mut self, diagnostics: Rc<lsp::Diagnostics>) {
        let text = self.buffer().text().clone();
        let items = diagnostics
            .as_slice()
            .iter()
            .map(|diagnostic| {
                let line = text.char_to_line(diagnostic.range.start);
                let column = diagnostic.range.start - text.line_to_char(line);
                let message = diagnostic
                    .message
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                let start = diagnostic.range.start;
                Item {
                    label: format!(
                        "{}:{} {} {}",
                        line + 1,
                        column + 1,
                        diagnostic.severity.label(),
                        message
                    ),
                    detail: None,
                    kind: None,
                    preview: None,
                    action: Box::new(move |app: &mut App| {
                        let previous = app.location();
                        app.set_cursor(start);
                        app.record_jump(previous);
                        app.info(message.clone());
                        Ok(())
                    }),
                }
            })
            .collect();
        self.choice("Diagnostics", items);
    }
}

#[cfg(test)]
mod tests {
    use super::{App, PREVIEW_CONTEXT, buffer_preview, split_lines};
    use crate::{
        syntax::{Syntax, install::Store},
        theme::Theme,
    };
    use ropey::Rope;

    #[test]
    fn highlights_split_into_per_line_runs_inside_each_line() {
        let store = Store::new().unwrap();
        let Ok(Some(loaded)) = store.load("lua", None) else {
            eprintln!("skipped: the lua grammar is not installed");
            return;
        };
        let theme = Theme::with_overrides(toml::Table::new()).unwrap();
        let text = Rope::from_str("local x = 1\nfunction f() end\n");
        let mut syntax = Syntax::new(loaded, &text, 0, &theme).unwrap();
        let spans = syntax.highlights(&text, 0..text.len_lines()).unwrap();
        let lines = split_lines(&text, &spans);
        assert_eq!(lines.len(), text.len_lines());
        for (line, runs) in lines.iter().enumerate() {
            let len = text.line(line).len_chars();
            for (range, _) in runs {
                assert!(range.start < range.end && range.end <= len);
            }
        }
        // `function` on the second line is a keyword, so the second line has a run.
        assert!(!lines[1].is_empty());
    }

    /// A file of `count` lines, `line 1` to `line N`.
    fn numbered_file(count: usize) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("numbers.txt");
        let text: String = (1..=count).map(|n| format!("line {n}\n")).collect();
        std::fs::write(&path, text).unwrap();
        (dir, path)
    }

    #[test]
    fn a_target_line_is_read_with_context_on_both_sides() {
        let (_dir, path) = numbered_file(1000);
        let text = App::read_preview(&path, Some(500)).unwrap();
        assert_eq!(text.first_line, 500 - PREVIEW_CONTEXT);
        assert_eq!(text.lines, 2 * PREVIEW_CONTEXT + 1);
        assert!(text.contains(500));
        assert!(text.text.starts_with("line 244\n"));
        assert!(text.text.contains("line 500\n"));
        assert!(text.text.ends_with("line 756\n"));
        assert!(text.covers(Some(500)));
        assert!(text.covers(Some(756)));
        assert!(!text.covers(Some(757)));
        assert!(!text.covers(None));
    }

    #[test]
    fn a_target_near_the_end_stops_at_the_last_line() {
        let (_dir, path) = numbered_file(1000);
        let text = App::read_preview(&path, Some(998)).unwrap();
        assert_eq!(text.first_line, 998 - PREVIEW_CONTEXT);
        assert_eq!(text.text.lines().last(), Some("line 1000"));
        assert_eq!(text.lines, 1000 - (998 - PREVIEW_CONTEXT) + 1);
    }

    #[test]
    fn a_target_near_the_start_starts_at_the_first_line() {
        let (_dir, path) = numbered_file(1000);
        let text = App::read_preview(&path, Some(3)).unwrap();
        assert_eq!(text.first_line, 1);
        assert!(text.text.starts_with("line 1\n"));
    }

    #[test]
    fn a_target_past_the_end_falls_back_to_the_top() {
        let (_dir, path) = numbered_file(10);
        let text = App::read_preview(&path, Some(50)).unwrap();
        assert_eq!(text.first_line, 1);
        assert_eq!(text.lines, 10);
        assert!(!text.contains(50));
        // The text still covers the request, so the read is not repeated.
        assert!(text.covers(Some(50)));
    }

    #[test]
    fn a_preview_without_a_line_is_the_top_of_the_file() {
        let (_dir, path) = numbered_file(1000);
        let text = App::read_preview(&path, None).unwrap();
        assert_eq!(text.first_line, 1);
        assert!(text.text.starts_with("line 1\n"));
        assert!(text.covers(None));
        // The whole file fits in the head, so a line in it is covered, and one past it is not.
        assert!(text.covers(Some(900)));
        assert!(!text.covers(Some(5000)));
    }

    #[test]
    fn binary_files_have_no_preview() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("binary.bin");
        std::fs::write(&path, b"line 1\n\0\n").unwrap();
        assert!(App::read_preview(&path, Some(1)).is_none());
        assert!(App::read_preview(&path, None).is_none());
    }

    #[test]
    fn buffer_previews_center_on_the_line_like_files() {
        let rope = Rope::from_str(
            &(1..=1000)
                .map(|n| format!("line {n}\n"))
                .collect::<String>(),
        );
        let text = buffer_preview(&rope, Some(500));
        assert_eq!(text.first_line, 500 - PREVIEW_CONTEXT);
        assert!(text.contains(500));
        assert!(text.text.starts_with("line 244\n"));
        assert!(text.covers(Some(500)));

        let top = buffer_preview(&rope, None);
        assert_eq!(top.first_line, 1);
        assert!(top.text.starts_with("line 1\n"));
    }
}
