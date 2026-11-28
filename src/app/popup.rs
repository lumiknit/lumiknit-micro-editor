//! The app's side of popups. The popup modules own their state and keys. This file opens
//! popups, fills in the parts that need app state (the finder's rows, previews, and the
//! messages), and acts on the outcomes.

use super::grep::Status;
use super::{App, buffer_label, lsp, resolve_path};
use super::{commands, commands::Cmd, files};
use crate::popup::{
    Answer, Body, Confirm, Finder, GotoInput, GotoTarget, Item, List, Outcome, Popup, Preview,
    Prompt, PromptKind, Row, list::PreviewKey, list::RowsKey, list::rank, render::ListView,
};
use crossterm::event::KeyEvent;
use std::{
    path::{Path, PathBuf},
    rc::Rc,
};

/// Largest preview read, in bytes.
const PREVIEW_LIMIT: usize = 32 * 1024;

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
        let has_previews =
            matches!(&list.body, Body::Fixed(items) if items.iter().any(|item| item.preview.is_some()));
        let wide = !list.corner && (finder || has_previews);
        let preview = if !wide {
            None
        } else {
            match &list.body {
                Body::Finder(found) => rows
                    .get(selected)
                    .and_then(|row| self.finder_preview(list, found, row)),
                Body::Explorer(_) => rows
                    .get(selected)
                    .and_then(|row| row.path.as_ref())
                    .and_then(|path| self.cached_preview(list, &Preview::Path(path.clone()))),
                Body::Fixed(_) => {
                    fixed_preview.and_then(|preview| self.cached_preview(list, preview))
                }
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
            Preview::Path(path) => self
                .documents
                .iter()
                .position(|doc| doc.buffer.path.as_deref() == Some(path.as_path())),
        }
    }

    /// Text of a preview, kept on the list while its source does not change.
    fn cached_preview(&self, list: &List, preview: &Preview) -> Option<Rc<str>> {
        let key = self.preview_key(preview)?;
        list.cached_preview(key, || self.load_preview(preview))
    }

    /// Reads the text of a preview: an open buffer's text, or a file's text when it is text.
    fn load_preview(&self, preview: &Preview) -> Option<String> {
        if let Some(index) = self.open_document(preview) {
            let text = self.documents.get(index)?.buffer.text();
            return Some(text.slice(..text.len_chars().min(PREVIEW_LIMIT)).to_string());
        }
        let Preview::Path(path) = preview else {
            return None;
        };
        Self::read_preview(path)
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
        let exact_command = palette
            .then(|| commands::find(query.trim()).ok())
            .flatten();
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
    fn finder_preview(&self, list: &List, finder: &Finder, row: &Row) -> Option<Rc<str>> {
        let preview = match &row.path {
            Some(path) => Preview::Path(path.clone()),
            None => match finder.targets.get(row.index)? {
                GotoTarget::Buffer(index) => Preview::Buffer(*index),
                GotoTarget::File(path, _) => Preview::Path(path.clone()),
            },
        };
        self.cached_preview(list, &preview)
    }

    /// Reads a file for a preview. Binary files and unreadable files have no text.
    fn read_preview(path: &Path) -> Option<String> {
        if !path.is_file() {
            return None;
        }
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
        match std::str::from_utf8(&bytes) {
            Ok(text) => Some(text.to_owned()),
            Err(error) if error.error_len().is_none() => {
                Some(String::from_utf8_lossy(&bytes[..error.valid_up_to()]).into_owned())
            }
            Err(_) => None,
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
                Row {
                    index,
                    text: format!("{shown}:{}: {}", found.line, found.text),
                    shortcut: None,
                    path: Some(found.path.clone()),
                    kind: None,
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

    /// Whether a grep search is running.
    pub fn grep_active(&self) -> bool {
        self.grep.is_searching()
    }

    pub fn poll_grep(&mut self) -> bool {
        self.grep.poll()
    }

    /// The commands the keymap binds to `event` in a text input, such as a popup's query or
    /// the search bar. `None` when the key is unbound. `selected` is whether the input has a
    /// selection, which picks the binding for that case.
    pub(super) fn input_commands(&self, event: KeyEvent, selected: bool) -> Option<Vec<Cmd>> {
        let prefix = self.config.keymap.advance(None, event.into())?;
        Some(prefix.action(selected)?.commands().to_vec())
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
        let outcome = popup.key(event, bound.as_deref(), &rows);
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
                self.apply_completion(completion, index);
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
                .map(|found| {
                    if let Some(column) = column {
                        self.jump_to_line_col(line, column);
                    }
                    found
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
                    Confirm::CloseBuffer => self
                        .require_path()
                        .and_then(|path| self.save_current(path, false))
                        .and_then(|()| self.close_buffer()),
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
            GotoInput::File(_) | GotoInput::Regex(_) | GotoInput::Grep(_) | GotoInput::Line { .. }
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
