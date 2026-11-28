use crate::{
    buffer::{Buffer, Edit, Selection, TextEncoding},
    config::{Config, StatusItem},
    edit::ChangeSet,
    keymap::{Key, Prefix, text_input_char},
    lsp::{self, Lsp},
    navigation::{History, Location},
    pane::Panes,
    search,
    syntax::{Syntax, install::Store},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
};
pub(crate) mod commands;
use commands::{Cmd, builtin};
mod completion;
pub use completion::Completion;
mod document;
pub(crate) mod files;
mod formatter;
pub(crate) use formatter::FormatterConfig;
mod git;
mod grep;
mod language;
mod mouse;
mod notice;
mod objects;
pub use notice::{Notice, NoticeLevel};
pub(crate) mod shell;
mod external;
mod save;
mod worker;
use document::Document;
use save::PendingSave;
use shell::ShellOptions;
use mouse::{Click, MouseSelection};
mod panes;
mod popup;
pub(crate) use files::resolve_path;
use files::workspace_files;
pub use panes::{Hit, HitTarget, PaneRender};
use crate::popup::GotoTarget;
pub use crate::popup::{Body, Confirm, Doc, Item, Keys, List, Popup, Preview, Prompt, PromptKind};

pub struct App {
    documents: Vec<Document>,
    panes: Panes,
    next_document_id: usize,
    pub popup: Option<Popup>,
    pub search: Option<search::Search>,
    pub quit: bool,
    pub redraw: bool,
    config: Config,
    pending: Option<PendingKey>,
    /// Set by a command that waits for one character, such as `select:inside`.
    pending_char: Option<objects::CharInput>,
    /// Document ids in the order they were shown, most recent first. `buffer:alternate`
    /// is the first one that is not the active document.
    recent: Vec<usize>,
    /// Document ids of the edits, most recent first. `buffer:last_modified` skips the
    /// active document.
    modified: Vec<usize>,
    commands: VecDeque<Cmd>,
    /// Selections before and after each `ts:smart_expand`, for `ts:smart_shrink`.
    expand_stack: Vec<(Vec<Selection>, Vec<Selection>)>,
    clipboard: Clipboard,
    store: Store,
    lsp: Lsp,
    /// `lsp:toggle` choices for this session, by language name. They win over the config.
    lsp_overrides: BTreeMap<String, bool>,
    navigation: History,
    git: git::Git,
    finder_hidden: bool,
    shell: shell::ShellState,
    /// A save that waits for `format_on_save` to finish.
    pending_save: Option<PendingSave>,
    /// The encoding of a reopen that waits for the confirm dialog.
    pending_encoding: Option<TextEncoding>,
    grep: grep::Grep,
    notices: VecDeque<Notice>,
    notices_hidden: bool,
    /// Languages that already got the missing-grammar notice this session.
    grammar_hints: BTreeSet<String>,
    click: Option<Click>,
    drag: Option<MouseSelection>,
}

/// The message for a file that could not be read as text in the chosen encoding.
fn read_error(path: &Path, error: &std::io::Error) -> String {
    if error.to_string() == crate::buffer::NOT_TEXT {
        crate::buffer::not_text_error(path)
    } else {
        format!("{}: {error}", path.display())
    }
}

struct PendingKey {
    prefix: Prefix,
    sequence: String,
}

struct Clipboard {
    system: Option<arboard::Clipboard>,
    memory: Option<String>,
    /// Pieces copied from several selections, with the joined text that went to the clipboard.
    pieces: Option<(String, Vec<String>)>,
}

impl Clipboard {
    fn new() -> Self {
        Self {
            system: arboard::Clipboard::new().ok(),
            memory: None,
            pieces: None,
        }
    }

    fn set(&mut self, text: String) {
        self.set_with_pieces(text, None);
    }

    /// Stores `text`. `pieces` holds the separate parts when it was copied from several
    /// selections, and `text` is their joined form.
    fn set_with_pieces(&mut self, text: String, pieces: Option<Vec<String>>) {
        if let Some(system) = self.system.as_mut()
            && system.set_text(text.clone()).is_err()
        {
            self.system = None;
        }
        self.pieces = pieces.map(|pieces| (text.clone(), pieces));
        self.memory = Some(text);
    }

    /// The pieces of a multi-selection copy, when `text` is still that copy's joined text.
    fn pieces_for(&self, text: &str) -> Option<&[String]> {
        self.pieces
            .as_ref()
            .filter(|(joined, _)| joined == text)
            .map(|(_, pieces)| pieces.as_slice())
    }

    fn get(&mut self) -> Option<String> {
        if let Some(system) = self.system.as_mut() {
            match system.get_text() {
                Ok(text) => return Some(text),
                Err(arboard::Error::ContentNotAvailable) => return None,
                Err(_) => self.system = None,
            }
        }
        self.memory.clone()
    }
}

impl App {
    pub fn new(paths: Vec<PathBuf>) -> Result<Self, String> {
        Self::new_with_input(paths, None)
    }

    /// Like [`App::new`]. With `input`, the text opens first in an unnamed dirty buffer, as
    /// `lu -` does with stdin.
    pub fn new_with_input(paths: Vec<PathBuf>, input: Option<String>) -> Result<Self, String> {
        let config_path = crate::paths::config()?;
        // Any problem in the user config (syntax, unknown key, bad value or binding) is an
        // error, and the editor starts with the built-in defaults only.
        let (config, problem) = match Config::load(&config_path) {
            Ok(config) => (config, None),
            Err(error) => (
                Config::defaults()?,
                Some((NoticeLevel::Error, format!("Configuration: {error}"))),
            ),
        };
        Self::with_config(paths, input, config, problem)
    }

    /// A read-only report. `file_name` is a virtual name that picks the syntax, such as `guide.md`.
    pub fn report(title: String, file_name: String, text: String) -> Result<Self, String> {
        let mut app = Self::new(Vec::new())?;
        app.documents[0].buffer = Buffer::report(title, file_name, text);
        app.refresh_document_settings();
        Ok(app)
    }

    #[cfg(test)]
    pub(crate) fn for_tests(paths: Vec<PathBuf>) -> Self {
        let mut config = Config::defaults().unwrap();
        // The shipped default hides line numbers; UI tests rely on numbered rows.
        config.settings.view.line_numbers = crate::layout::LineNumbers::Absolute;
        Self::with_config(paths, None, config, None).unwrap()
    }

    /// Puts diagnostics on the active buffer, which needs a path.
    #[cfg(test)]
    pub(crate) fn set_diagnostics_for_tests(&mut self, items: Vec<lsp::Diagnostic>) {
        let path = self.buffer().path.clone().expect("a named buffer");
        self.lsp.set_diagnostics_for_test(&path, items);
    }

    fn with_config(
        paths: Vec<PathBuf>,
        input: Option<String>,
        config: Config,
        problem: Option<(NoticeLevel, String)>,
    ) -> Result<Self, String> {
        let mut app = Self {
            documents: Vec::new(),
            panes: Panes::default(),
            next_document_id: 0,
            popup: None,
            search: None,
            quit: false,
            redraw: false,
            config,
            pending: None,
            pending_char: None,
            recent: Vec::new(),
            modified: Vec::new(),
            commands: VecDeque::new(),
            expand_stack: Vec::new(),
            clipboard: Clipboard::new(),
            git: git::Git::default(),
            finder_hidden: false,
            shell: shell::ShellState::default(),
            pending_save: None,
            pending_encoding: None,
            grep: grep::Grep::default(),
            notices: VecDeque::new(),
            notices_hidden: false,
            grammar_hints: BTreeSet::new(),
            store: Store::new()?,
            lsp: Lsp::default(),
            lsp_overrides: BTreeMap::new(),
            navigation: History::default(),
            click: None,
            drag: None,
        };
        if let Some((level, text)) = problem {
            app.notify(level, text);
        }
        if let Some(error) = app.config.theme_error.take() {
            app.notify(NoticeLevel::Error, format!("Theme: {error}. Using the default theme."));
        }
        if let Some(input) = input {
            app.add_document(Buffer::from_input(&input));
        }
        for path in paths {
            if let Err(error) = app.open(&path) {
                app.error(error);
            }
        }
        if app.documents.is_empty() {
            app.add_document(Buffer::new(None).map_err(|error| error.to_string())?);
        }
        app.select_document(0);
        Ok(app)
    }

    /// Puts the cursor of each startup file at its 1-based line and column.
    pub fn place_cursors(&mut self, positions: &[(PathBuf, usize, usize)]) {
        for (path, line, column) in positions {
            if let Some(document) = self
                .documents
                .iter_mut()
                .find(|document| document.buffer.path.as_deref() == Some(path.as_path()))
            {
                document.buffer.move_to_position(*line, *column);
            }
        }
        self.focus_cursor();
    }

    pub fn buffer(&self) -> &Buffer {
        self.pane_buffer(self.panes.active)
    }

    fn buffer_mut(&mut self) -> &mut Buffer {
        let index = self.active_document();
        if self.panes.showing_saved(self.panes.active) {
            return self
                .panes
                .comparison
                .as_mut()
                .unwrap()
                .saved
                .as_mut()
                .unwrap();
        }
        &mut self.documents[index].buffer
    }

    fn open(&mut self, path: &Path) -> Result<(), String> {
        let path = resolve_path(path)?;
        if let Some(index) = self
            .documents
            .iter()
            .position(|document| document.buffer.path.as_ref() == Some(&path))
        {
            self.select_document(index);
            return Ok(());
        }
        match Buffer::new(Some(path.clone())) {
            Ok(buffer) => {
                self.install_document(path, buffer);
                Ok(())
            }
            // One encoding picker at a time. A second such file at startup is reported instead.
            Err(error) if crate::buffer::is_not_utf8(&error) && self.popup.is_some() => Err(format!(
                "{}: not valid UTF-8 (open it alone to choose an encoding)",
                path.display()
            )),
            Err(error) if crate::buffer::is_not_utf8(&error) => {
                self.ask_encoding(path);
                Ok(())
            }
            Err(error) => Err(read_error(&path, &error)),
        }
    }

    /// Shows the encoding picker for a file that is not valid UTF-8. Picking one opens the
    /// file in it; Esc opens nothing.
    fn ask_encoding(&mut self, path: PathBuf) {
        let title = format!("Open {} in encoding", path.display());
        let items = commands::file::encoding_items(move |app: &mut App, encoding| {
            app.open_encoded(path.clone(), encoding)
        });
        self.menu(List::new(title, Body::Fixed(items)));
    }

    /// Opens `path` as text in `encoding`, which the user chose.
    fn open_encoded(&mut self, path: PathBuf, encoding: TextEncoding) -> Result<(), String> {
        let buffer = Buffer::load(Some(path.clone()), encoding.codec)
            .map_err(|error| read_error(&path, &error))?;
        self.install_document(path, buffer);
        Ok(())
    }

    /// Adds a buffer read from `path`, in place of an unnamed empty buffer when that is the only one.
    fn install_document(&mut self, path: PathBuf, buffer: Buffer) {
        if self.panes.split.is_none()
            && self.documents.len() == 1
            && self.buffer().path.is_none()
            && !self.buffer().dirty()
        {
            self.documents.clear();
            self.panes = Panes::default();
        }
        self.add_document(buffer);
        let index = self.active_document();
        self.navigation.reopen(self.documents[index].id, &path);
        self.attach_lsp(index);
    }

    /// Reloads the active buffer from disk in `encoding`. A dirty buffer is confirmed first.
    fn reopen_with_encoding(&mut self, encoding: TextEncoding) -> Result<(), String> {
        let index = self.active_document();
        if self.documents[index].buffer.dirty() {
            self.pending_encoding = Some(encoding);
            self.popup = Some(Popup::Confirm(Confirm::ReopenEncoding));
            return Ok(());
        }
        self.reload_buffers_as(Some(index), Some(encoding))
    }

    /// Saves the active buffer in `encoding`. The buffer keeps the encoding only if the save
    /// succeeds (an overwrite confirm keeps it until the answer).
    fn save_with_encoding(&mut self, encoding: TextEncoding) -> Result<(), String> {
        let path = self.require_path()?;
        let index = self.active_document();
        let buffer = &mut self.documents[index].buffer;
        if !buffer.can_encode(encoding) {
            return Err(format!(
                "Some characters cannot be saved as {}",
                encoding.name()
            ));
        }
        let previous = buffer.encoding();
        buffer.set_encoding(encoding);
        let result = self.save_current(path, false);
        if result.is_err() {
            self.documents[index].buffer.set_encoding(previous);
        }
        result
    }

    fn add_document(&mut self, buffer: Buffer) {
        let index = self.documents.len();
        self.documents
            .push(Document::new(self.next_document_id, buffer));
        self.next_document_id += 1;
        self.select_document(index);
        self.refresh_document_settings();
        self.refresh_git(index);
    }

    fn location(&self) -> Location {
        let document = &self.documents[self.active_document()];
        Location {
            document: document.id,
            path: document.buffer.path.clone(),
            offset: document.buffer.selections()[0].head,
        }
    }

    fn record_jump(&mut self, previous: Location) {
        let location = self.location();
        if location.document != previous.document || location.offset != previous.offset {
            self.navigation.record(previous);
        }
    }

    fn open_file(&mut self, path: &Path, line: Option<usize>) -> Result<(), String> {
        let previous = self.location();
        self.open(path)?;
        self.finish_jump(previous, line);
        Ok(())
    }

    fn switch_buffer(&mut self, index: usize, line: Option<usize>) {
        let previous = self.location();
        self.select_document(index);
        self.finish_jump(previous, line);
    }

    fn finish_jump(&mut self, previous: Location, line: Option<usize>) {
        if let Some(line) = line {
            self.buffer_mut().move_to_line(line);
            self.focus_cursor();
        }
        self.record_jump(previous);
    }

    fn traverse_history(&mut self, forward: bool) -> Result<(), String> {
        let previous = self.location();
        let mut skipped_error = None;
        while let Some(location) = self.navigation.pop(forward) {
            if let Some(index) = self
                .documents
                .iter()
                .position(|doc| doc.id == location.document)
            {
                self.select_document(index);
            } else if let Some(path) = &location.path {
                if !path.is_file() {
                    continue;
                }
                if let Err(error) = self.open(path) {
                    skipped_error = Some(error);
                    continue;
                }
            } else {
                continue;
            }
            let offset = location.offset.min(self.buffer().text().len_chars());
            if self.documents[self.active_document()].id == previous.document
                && offset == previous.offset
            {
                continue;
            }
            self.set_cursor(offset);
            self.navigation.push(previous, !forward);
            return Ok(());
        }
        Err(skipped_error.unwrap_or_else(|| {
            if forward {
                "No next jump".into()
            } else {
                "No previous jump".into()
            }
        }))
    }

    fn attach_lsp(&mut self, index: usize) {
        let document = &self.documents[index];
        let Some(path) = document.buffer.path.as_deref() else {
            return;
        };
        let Some((name, rule)) = document.language(&self.config.languages) else {
            return;
        };
        let Some(config) = &rule.lsp else {
            return;
        };
        if !self.lsp_enabled(name, config) {
            return;
        }
        if let Err(error) = self.lsp.attach(path, config, document.buffer.text()) {
            self.error(error);
        }
    }

    /// Whether the language server of `name` runs: the session's `lsp:toggle` choice when
    /// there is one, else the `enabled` setting of its config.
    fn lsp_enabled(&self, name: &str, config: &crate::lsp::ServerConfig) -> bool {
        self.lsp_overrides
            .get(name)
            .copied()
            .unwrap_or(config.enabled)
    }

    /// Flips the language server of the active buffer's language for this session. Turning
    /// it off closes the documents and stops the servers no other document uses.
    pub(super) fn toggle_lsp(&mut self) -> Result<(), String> {
        let index = self.active_document();
        let Some((name, rule)) = self.documents[index].language(&self.config.languages) else {
            return Err("This buffer has no language".into());
        };
        let name = name.to_owned();
        let Some(config) = &rule.lsp else {
            return Err(format!("No language server is configured for {name}"));
        };
        let enabled = !self.lsp_enabled(&name, config);
        self.lsp_overrides.insert(name.clone(), enabled);
        let members: Vec<usize> = (0..self.documents.len())
            .filter(|&index| {
                self.documents[index]
                    .language(&self.config.languages)
                    .is_some_and(|(language, _)| language == name)
            })
            .collect();
        if enabled {
            for index in members {
                self.attach_lsp(index);
            }
            self.info(format!("Language server on for {name}"));
        } else {
            for index in members {
                if let Some(path) = self.documents[index].buffer.path.clone() {
                    self.lsp.close(&path);
                }
            }
            self.lsp.stop_unused_servers();
            self.info(format!("Language server off for {name}"));
        }
        Ok(())
    }

    /// Sets the language of the active buffer, or detects it from the file name when `None`.
    /// The buffer's settings, grammar and language server follow the new language.
    pub(super) fn set_language(&mut self, language: Option<String>) -> Result<(), String> {
        if let Some(name) = &language
            && self.config.languages.rule(name).is_none()
        {
            return Err(format!("Unknown language: {name}"));
        }
        let index = self.active_document();
        if let Some(path) = self.documents[index].buffer.path.clone() {
            self.lsp.close(&path);
        }
        let message = match &language {
            Some(name) => format!("Language: {name}"),
            None => "Language: detected from file name".into(),
        };
        self.info(message);
        self.documents[index].chosen_language = language;
        if let Err(error) = self.documents[index].configure(&self.store, &self.config) {
            self.error(format!("Tree-sitter: {error}"));
        } else {
            self.hint_missing_grammar(index);
        }
        self.attach_lsp(index);
        Ok(())
    }

    fn restart_lsp(&mut self) {
        self.lsp = Lsp::default();
        for index in 0..self.documents.len() {
            self.attach_lsp(index);
        }
    }

    pub fn lsp_active(&self) -> bool {
        self.lsp.active()
    }

    pub fn lsp_busy(&self) -> bool {
        self.lsp.busy()
    }

    /// The status line's language server text while a server starts or reports progress.
    pub fn lsp_progress_title(&self) -> Option<String> {
        self.lsp.progress_title()
    }

    pub fn diagnostics(&self) -> Option<Rc<lsp::Diagnostics>> {
        self.pane_diagnostics(self.panes.active)
    }

    pub fn poll_lsp(&mut self) -> bool {
        let events = self.lsp.poll();
        let changed = !events.is_empty();
        for event in events {
            match event {
                lsp::Event::Error(error) => {
                    self.error(error);
                    // Responses to pending requests are lost with the server.
                    self.abandon_pending_completion();
                }
                lsp::Event::Completion(origin, positions, items) => {
                    self.receive_completion(origin, positions, items);
                }
                lsp::Event::Formatting(origin, positions, result) => {
                    self.receive_formatting(origin, positions, result);
                }
                lsp::Event::Definition(kind, origin, result) if self.at_origin(&origin) => match result {
                    Err(error) => self.lsp_failed(error),
                    Ok(targets) if targets.is_empty() => {
                        self.info(format!("No {} found", kind.noun()))
                    }
                    Ok(mut targets) if targets.len() == 1 => {
                        if let Err(error) = self.jump_to_definition(&targets.remove(0)) {
                            self.error(error);
                        }
                    }
                    Ok(targets) => {
                        self.definitions_menu(kind, targets);
                    }
                },
                lsp::Event::Symbols(path, result) if self.buffer().path.as_ref() == Some(&path) => {
                    if let Some(Popup::List(List {
                        body: Body::Finder(crate::popup::Finder { symbols, .. }),
                        input,
                        selected,
                        ..
                    })) = &mut self.popup
                        && input.text().starts_with('@')
                    {
                        match result {
                            Ok(items) => {
                                *symbols = Some(items);
                                *selected = 0;
                            }
                            Err(error) => self.lsp_failed(error),
                        }
                    }
                }
                lsp::Event::Hover(origin, result) if self.at_origin(&origin) => match result {
                    Err(error) => self.lsp_failed(error),
                    Ok(Some(text)) if !text.trim().is_empty() => {
                        self.popup = Some(Popup::Doc(Doc {
                            title: "Hover",
                            text,
                            anchor: crate::popup::Anchor::Cursor,
                            markdown: true,
                            dismiss: crate::popup::Dismiss::Passthrough,
                        }));
                    }
                    Ok(_) => self.info("No hover information"),
                },
                lsp::Event::Rename(encoding, result) => {
                    if let Err(error) = result.and_then(|changes| self.apply_changes(changes, encoding))
                    {
                        self.error(format!("Rename: {error}"));
                    }
                }
                lsp::Event::References(result) => match result {
                    Err(error) => self.lsp_failed(error),
                    Ok(targets) if targets.is_empty() => self.info("No references found"),
                    Ok(targets) => {
                        self.reference_menu(targets);
                    }
                },
                lsp::Event::CodeActions(encoding, result) => match result {
                    Err(error) => self.lsp_failed(error),
                    Ok(actions) if actions.is_empty() => self.info("No code actions here"),
                    Ok(actions) => {
                        self.code_action_menu(actions, encoding);
                    }
                },
                lsp::Event::ResolvedAction(encoding, result) => {
                    if let Err(error) =
                        result.and_then(|action| self.apply_code_action(action, encoding))
                    {
                        self.error(error);
                    }
                }
                lsp::Event::CommandDone(result) => {
                    if let Err(error) = result {
                        self.lsp_failed(format!("command: {error}"));
                    }
                }
                lsp::Event::ServerEdit(encoding, result) => {
                    if let Err(error) = result.and_then(|changes| self.apply_changes(changes, encoding))
                    {
                        self.error(error);
                    }
                }
                lsp::Event::Definition(..)
                | lsp::Event::Symbols(..)
                | lsp::Event::Hover(..)
                | lsp::Event::DiagnosticsChanged
                | lsp::Event::Progress => {}
            }
        }
        changed
    }

    /// Shows a failed language server request. Every LSP failure uses the `LSP:` prefix.
    fn lsp_failed(&mut self, error: impl std::fmt::Display) {
        self.error(format!("LSP: {error}"));
    }

    fn at_origin(&self, origin: &lsp::Origin) -> bool {
        self.search.is_none()
            && self.popup.is_none()
            && !self.showing_saved(self.active_pane())
            && self.buffer().path.as_ref() == Some(&origin.path)
            && self.buffer().selections()[0].head == origin.offset
    }

    fn set_cursor(&mut self, offset: usize) {
        self.buffer_mut()
            .set_selections(vec![Selection::cursor(offset)]);
        self.focus_cursor();
    }

    fn jump_to_definition(&mut self, target: &lsp::Target) -> Result<(), String> {
        let previous = self.location();
        let previous_index = self.active_document();
        self.open(&target.path)?;
        let text = self.buffer().text();
        let Some(offset) = lsp::Positions::of(target.encoding, text).offset(text, target.position)
        else {
            self.select_document(previous_index);
            return Err("Definition position is outside the file".into());
        };
        if self.documents[self.active_document()].id != previous.document
            || offset != previous.offset
        {
            self.set_cursor(offset);
            self.record_jump(previous);
        }
        Ok(())
    }

    pub fn key(&mut self, event: KeyEvent) {
        self.click = None;
        self.drag = None;
        if event.code == KeyCode::Esc && self.pending.is_none() && self.completing() {
            // A selected (previewed) candidate is accepted, as Enter does. With none
            // selected, Esc only closes the list.
            if self.candidate_previewed() {
                self.popup_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            } else {
                self.cancel_completion();
            }
            return;
        }
        // Esc stops a running shell command before any other Esc behavior.
        if event.code == KeyCode::Esc && self.cancel_shell() {
            return;
        }
        if self.search.is_some() {
            self.search_key(event);
            return;
        }
        // A command that waits for a character takes the next key. Any key that is not a
        // character, such as Esc, cancels it.
        if let Some(input) = self.pending_char.take() {
            self.popup = None;
            match text_input_char(&event) {
                Some(ch) => {
                    if let Err(error) = self.finish_char_input(input, ch) {
                        self.error(error);
                    }
                }
                None => self.info("Cancelled"),
            }
            return;
        }
        if let Some(prefix) = self.pending.take() {
            if !self.completing() {
                self.popup = None;
            }
            // Esc cancels the sequence and runs nothing.
            if event.code == KeyCode::Esc {
                return;
            }
            let key = Key::from(event);
            if self.resolve_key(Some(&prefix), key) {
                return;
            }
            self.dismiss_completion();
            self.commands.clear();
            self.warning(format!(
                "Unknown key sequence · {} {}",
                prefix.sequence,
                key.label()
            ));
            return;
        }
        // A hover card closes on the next key, and that key still runs.
        if matches!(
            self.popup,
            Some(Popup::Doc(Doc {
                dismiss: crate::popup::Dismiss::Passthrough,
                ..
            }))
        ) {
            self.popup = None;
        }
        if self.popup.is_some() && !self.completing() {
            self.popup_key(event);
            return;
        }
        if self.resolve_key(None, event.into()) {
            return;
        }
        self.dismiss_completion();
        if let Some(ch) = text_input_char(&event) {
            let limit = self.config.settings.editor.undo_limit;
            self.edit_buffer(|buffer, _| buffer.type_character(ch, limit));
            self.show_completion(Some(ch));
        }
    }

    pub fn mouse_enabled(&self, terminal_supports_mouse: bool) -> bool {
        self.config
            .settings
            .ui
            .mouse
            .enabled
            .unwrap_or(terminal_supports_mouse)
    }

    pub fn cursor_in(&self) -> usize {
        self.config.settings.ui.cursor_in
    }

    fn focus_cursor(&mut self) {
        self.active_view().focus_cursor();
        if let Some(comparison) = &mut self.panes.comparison {
            comparison.follow = true;
        }
    }

    fn detach_cursor(&mut self) {
        self.active_view().detach_cursor();
        if let Some(comparison) = &mut self.panes.comparison {
            comparison.follow = false;
        }
    }

    fn resolve_key(&mut self, prefix: Option<&PendingKey>, key: Key) -> bool {
        let selected = self.buffer().has_selection();
        let Some(next) = self
            .config
            .keymap
            .advance(prefix.map(|pending| &pending.prefix), key)
        else {
            return false;
        };
        let Some(action) = next.action(selected) else {
            return false;
        };
        if let Some(hints) = &action.hints {
            self.buffer_mut().break_group();
            let label = key.label();
            let sequence = prefix.map_or_else(
                || label.clone(),
                |pending| format!("{} {label}", pending.sequence),
            );
            if !self.completing() {
                self.popup = Some(Popup::Keys(Keys {
                    title: format!("Pending key sequence · {sequence}"),
                    hints: Rc::clone(hints),
                }));
            }
            self.pending = Some(PendingKey {
                prefix: next,
                sequence,
            });
        } else {
            self.run_key_commands(action.commands());
        }
        true
    }

    fn run_key_commands(&mut self, commands: &[Cmd]) {
        if !self.completion_command(commands) {
            self.dismiss_completion();
            self.run(commands.iter().copied());
        }
    }

    pub fn paste(&mut self, text: &str) {
        self.dismiss_completion();
        if let Some(mut search) = self.search.take() {
            search.input.insert(text);
            search.refresh(self.buffer());
            self.search = Some(search);
            self.focus_cursor();
            return;
        }
        let mut popup = self.popup.take();
        match popup.as_mut() {
            Some(Popup::List(list)) => {
                let previous = list.input.text().to_owned();
                list.input.insert(text);
                let input = list.input.text().to_owned();
                if matches!(list.body, Body::Finder(_)) {
                    self.palette_query_changed(list, &previous, &input);
                }
                list.selected = 0;
            }
            Some(Popup::Prompt(prompt)) => {
                prompt.input.insert(text);
            }
            Some(_) => {}
            None => self.insert_text(text),
        }
        self.popup = popup;
    }

    /// Pastes `text` at every cursor. Text copied from several selections goes to the
    /// cursors one piece each, when there are as many cursors as pieces.
    fn insert_text(&mut self, text: &str) {
        let limit = self.config.settings.editor.undo_limit;
        let pieces = self
            .clipboard
            .pieces_for(text)
            .filter(|pieces| pieces.len() == self.buffer().selections().len())
            .map(<[String]>::to_vec);
        match pieces {
            Some(pieces) => self.edit_buffer(|buffer, _| buffer.insert_pieces(&pieces, limit)),
            None => self.edit_buffer(|buffer, _| buffer.type_text(text, Edit::Command, limit)),
        }
    }

    /// Refuses a change to the active pane's text when the pane is read-only. Commands that
    /// edit, save, or open a prompt for either call this before any side effect.
    pub(super) fn require_writable(&self) -> Result<(), String> {
        if self.pane_read_only(self.active_pane()) {
            return Err("Buffer is read-only".into());
        }
        Ok(())
    }

    /// The one place buffer text changes from the active pane. A read-only pane warns and
    /// changes nothing.
    fn edit_buffer(
        &mut self,
        edit: impl FnOnce(&mut Buffer, Option<&Syntax>) -> Option<ChangeSet>,
    ) {
        if let Err(message) = self.require_writable() {
            self.warning(message);
            return;
        }
        self.focus_cursor();
        let index = self.active_document();
        self.edit_document(index, edit);
    }

    /// Runs an edit on the document at `index`, then updates everything that follows the
    /// text: jumps, panes, syntax, git, and the language server.
    fn edit_document(
        &mut self,
        index: usize,
        edit: impl FnOnce(&mut Buffer, Option<&Syntax>) -> Option<ChangeSet>,
    ) {
        let document = &mut self.documents[index];
        if let Some(change) = edit(&mut document.buffer, document.syntax.as_ref()) {
            // A completion response for the old text would be dropped, so stop waiting for it.
            self.abandon_pending_completion();
            self.clear_warnings();
            let document = &mut self.documents[index];
            self.navigation.apply_change(document.id, &change);
            for pane in &mut self.panes.entries {
                if let Some(state) = pane.views.get_mut(&document.id) {
                    state.viewport.apply_change(&change, &document.buffer);
                    if let Some(selections) = &mut state.selections {
                        for selection in selections {
                            selection.anchor = change.map_offset(selection.anchor);
                            selection.head = change.map_offset(selection.head);
                        }
                    }
                }
            }
            if let Some(comparison) = &mut self.panes.comparison {
                comparison.alignment = None;
            }
            if let Some(syntax) = &mut document.syntax {
                syntax.update(&change, document.buffer.text());
            }
            document.git.shift(&change, document.buffer.text());
            document.last_change = document.last_change.map(|offset| change.map_offset(offset));
            let id = document.id;
            document.last_change = Some(document.buffer.selections()[0].head);
            self.modified.retain(|&other| other != id);
            self.modified.insert(0, id);
            if let Some(path) = &document.buffer.path {
                self.lsp.change(path, &change, document.buffer.text());
            }
        }
    }

    pub fn shortcut(&self, command: Cmd, selected: bool) -> Option<&str> {
        self.config.keymap.shortcut(command, selected)
    }

    /// Whether the buffer's indentation is what `languages.default` gives its detected indent.
    pub fn indent_is_default(&self, buffer: &Buffer) -> bool {
        let default = self
            .config
            .languages
            .base_editing()
            .clone()
            .resolve(buffer.detected_indentation());
        buffer.indentation() == default.indent
    }

    pub fn status_items(&self) -> (&[StatusItem], &[StatusItem]) {
        (
            &self.config.settings.ui.status_bar_left,
            &self.config.settings.ui.status_bar_right,
        )
    }

    fn search_key(&mut self, event: KeyEvent) {
        let Some(mut search) = self.search.take() else {
            return;
        };
        match event.code {
            KeyCode::Esc => {
                // The marked matches become the selections, or else the current match.
                let selections = search.escape_selections();
                if !selections.is_empty() {
                    self.buffer_mut().set_selections(selections);
                }
                self.focus_cursor();
                self.run([]);
                return;
            }
            KeyCode::Enter if event.modifiers == KeyModifiers::ALT => {
                let selections = search.into_selections();
                if !selections.is_empty() {
                    self.buffer_mut().set_selections(selections);
                }
                self.focus_cursor();
                self.run([]);
                return;
            }
            KeyCode::Enter if event.modifiers.contains(KeyModifiers::SHIFT) => search.advance(true),
            KeyCode::Enter => search.advance(false),
            _ => {
                let bound = self.input_commands(event, search.input.has_selection());
                if bound
                    .as_deref()
                    .is_some_and(|commands| commands.contains(&builtin("edit:select_next_occurrence")))
                {
                    search.mark_current();
                    self.search = Some(search);
                    self.focus_cursor();
                    return;
                }
                let keyed = crate::popup::input::run_keys(&mut search.input, bound.as_deref(), &event);
                // Vertical movement steps through the matches.
                for _ in 0..keyed.rows.unsigned_abs() {
                    search.advance(keyed.rows < 0);
                }
                if let Some(text) = keyed.copied {
                    self.clipboard.set(text);
                }
                if keyed.paste {
                    self.search = Some(search);
                    if let Some(text) = self.clipboard.get() {
                        self.paste(&text);
                    }
                    return;
                }
                if keyed.changed {
                    search.refresh(self.buffer());
                }
            }
        }
        self.search = Some(search);
        self.focus_cursor();
    }

    fn replace(&mut self, input: &str) -> Result<(), String> {
        let replacements = search::replacements(self.buffer(), input)?;
        let count = replacements.len();
        let limit = self.config.settings.editor.undo_limit;
        self.edit_buffer(|buffer, _| buffer.replace_matches(replacements, limit));
        self.info(format!("{count} replacements"));
        Ok(())
    }

    fn run<I>(&mut self, commands: I)
    where
        I: IntoIterator<Item = Cmd>,
        I::IntoIter: DoubleEndedIterator,
    {
        for command in commands.into_iter().rev() {
            self.commands.push_front(command);
        }
        while !self.quit && self.popup.is_none() && self.search.is_none() {
            let Some(command) = self.commands.pop_front() else {
                break;
            };
            // Consecutive backspaces share one undo group.
            if command.id() != "edit:backspace" {
                self.buffer_mut().break_group();
            }
            if command.id().starts_with("nav:") || command.id().starts_with("edit:select") {
                self.clear_warnings();
            }
            if let Err(error) = command.run(self) {
                self.error(error);
                self.commands.clear();
            }
        }
    }

    fn require_path(&self) -> Result<PathBuf, String> {
        self.buffer()
            .path
            .clone()
            .ok_or_else(|| "Buffer has no file path. Use Save File As.".into())
    }

    fn goto_palette(&mut self, initial: &str) -> Result<(), String> {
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

    fn goto_workspace(&mut self) -> Result<(PathBuf, Vec<GotoTarget>), String> {
        let (root, files, truncated) = workspace_files(self.finder_hidden)?;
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

    fn explorer(&mut self, save: bool) -> Result<(), String> {
        let root = self
            .buffer()
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .map_or_else(std::env::current_dir, Ok)
            .map_err(|error| error.to_string())?;
        let title = if save { "Save file as" } else { "File explorer" };
        self.menu(List::new(
            title,
            Body::Explorer(crate::popup::Explorer::new(root, save)),
        ));
        Ok(())
    }

    fn save_as(&mut self, input: &Path) -> Result<(), String> {
        let path = resolve_path(input)?;
        if self.documents.iter().enumerate().any(|(index, document)| {
            index != self.active_document() && document.buffer.path.as_ref() == Some(&path)
        }) {
            return Err("File is already open in another buffer".into());
        }
        self.save_current(path, false)
    }

    fn save_all(&mut self) -> Result<(), String> {
        if let Some(index) = self
            .documents
            .iter()
            .position(|document| document.buffer.dirty() && document.buffer.path.is_none())
        {
            self.select_document(index);
            return Err("An unsaved buffer has no path. Use Save File As.".into());
        }
        for index in 0..self.documents.len() {
            if !self.documents[index].buffer.dirty() {
                continue;
            }
            // Formatting is not run here: it is asynchronous. Use file:save for format_on_save.
            let path = self.documents[index].buffer.path.clone().expect("checked paths");
            if let Err(error) = self.save_document(index, path, false) {
                self.select_document(index);
                return Err(error);
            }
        }
        self.info("Saved all buffers");
        Ok(())
    }

    fn save_all_and_quit(&mut self) -> Result<(), String> {
        if let Some(index) = self
            .documents
            .iter()
            .position(|doc| doc.buffer.dirty() && doc.buffer.path.is_none())
        {
            self.select_document(index);
            self.explorer(true)?;
            self.commands.push_front(builtin("file:save_all_quit"));
        } else {
            self.save_all()?;
            self.quit = true;
        }
        Ok(())
    }

    fn confirm(&mut self, confirmation: Confirm) -> Result<(), String> {
        match confirmation {
            Confirm::Quit => self.quit = true,
            Confirm::CloseBuffer => self.close_buffer()?,
            Confirm::CloseAll => commands::file::close_all_buffers(self)?,
            Confirm::Reload => self.reload_buffers(Some(self.active_document()))?,
            Confirm::ReloadAll => self.reload_buffers(None)?,
            Confirm::ReopenEncoding => {
                let encoding = self.pending_encoding.take();
                self.reload_buffers_as(Some(self.active_document()), encoding)?;
            }
            Confirm::Overwrite => self.save_current(self.require_path()?, true)?,
        }
        Ok(())
    }

    fn reload_buffers(&mut self, target: Option<usize>) -> Result<(), String> {
        self.reload_buffers_as(target, None)
    }

    /// Reloads buffers from disk. Each keeps its encoding unless `encoding` is given.
    fn reload_buffers_as(
        &mut self,
        target: Option<usize>,
        encoding: Option<TextEncoding>,
    ) -> Result<(), String> {
        let mut reloaded = Vec::new();
        for (index, document) in self.documents.iter().enumerate() {
            if target.is_some_and(|target| target != index) {
                continue;
            }
            if let Some(path) = &document.buffer.path {
                let encoding = encoding.unwrap_or(document.buffer.encoding());
                let buffer = Buffer::reload(path, encoding.codec)
                    .map_err(|error| read_error(path, &error))?;
                reloaded.push((index, buffer));
            }
        }

        let message = match reloaded.len() {
            0 => "No file buffers to reload".into(),
            1 => "Reloaded 1 buffer".into(),
            count => format!("Reloaded {count} buffers"),
        };
        self.info(message);
        for (index, buffer) in reloaded {
            let id = self.documents[index].id;
            let path = buffer.path.as_ref().expect("reloaded from disk");
            self.lsp.close(path);
            let chosen_language = self.documents[index].chosen_language.clone();
            self.documents[index] = Document::new(id, buffer);
            self.documents[index].chosen_language = chosen_language;
            for pane in &mut self.panes.entries {
                pane.views.remove(&id);
            }
            if let Some(comparison) = &mut self.panes.comparison {
                comparison.alignment = None;
            }
            if let Err(error) = self.documents[index].configure(&self.store, &self.config) {
                self.error(format!("Tree-sitter: {error}"));
            }
            self.refresh_git(index);
            self.update_saved_comparison(index);
            self.attach_lsp(index);
        }
        Ok(())
    }

    fn close_buffer(&mut self) -> Result<(), String> {
        let scratch = if self.documents.len() == 1 {
            Some(Buffer::new(None).map_err(|error| error.to_string())?)
        } else {
            None
        };
        let index = self.active_document();
        if self.panes.comparison.is_some() {
            self.leave_comparison();
        }
        let document = self.documents.remove(index);
        self.recent.retain(|&id| id != document.id);
        self.modified.retain(|&id| id != document.id);
        if let Some(path) = &document.buffer.path {
            self.lsp.close(path);
        }
        if let Some(scratch) = scratch {
            for pane in &mut self.panes.entries {
                pane.views.clear();
            }
            self.add_document(scratch);
        } else {
            for pane in &mut self.panes.entries {
                pane.views.remove(&document.id);
                if pane.document > index {
                    pane.document -= 1;
                } else if pane.document == index {
                    pane.document = index.min(self.documents.len() - 1);
                }
            }
            self.restore_selection();
        }
        Ok(())
    }

    fn refresh_document_settings(&mut self) {
        let index = self.active_document();
        if let Err(error) = self.documents[index].configure(&self.store, &self.config) {
            self.error(format!("Tree-sitter: {error}"));
        } else {
            self.hint_missing_grammar(index);
        }
    }

    /// Tells the user once per language and session when the buffer's language has a grammar
    /// configured but none installed, and how to install it.
    fn hint_missing_grammar(&mut self, index: usize) {
        let document = &self.documents[index];
        if document.syntax.is_some() {
            return;
        }
        let Some((name, rule)) = document.language(&self.config.languages) else {
            return;
        };
        if rule.grammar.is_none() || !self.grammar_hints.insert(name.to_owned()) {
            return;
        }
        let name = name.to_owned();
        self.info(format!("No grammar for {name}: lu --update-grammars {name}"));
    }

    pub fn autocomplete_options(&self) -> &crate::config::AutocompleteOptions {
        &self.config.settings.autocomplete
    }

    pub fn theme(&self) -> &crate::theme::Theme {
        &self.config.theme
    }

    pub fn diagnostic_options(&self) -> &crate::config::DiagnosticOptions {
        &self.config.settings.ui.diagnostics
    }
}

/// The emacs-style state prefix of a buffer: `*` when modified, `%` when read-only, and a
/// space when clean. Labels put it before the path, as in `* src/main.rs`.
pub(crate) fn buffer_marker(buffer: &Buffer) -> &'static str {
    if buffer.is_report() {
        "%"
    } else if buffer.dirty() {
        "*"
    } else {
        " "
    }
}

/// Strips the prefix written by [`buffer_marker`] from a label, if it has one.
pub(crate) fn unmarked_label(label: &str) -> &str {
    match label.as_bytes() {
        [b'*' | b'%' | b' ', b' ', ..] => &label[2..],
        _ => label,
    }
}

fn buffer_label(document: &Document) -> String {
    format!(
        "{} {}",
        buffer_marker(&document.buffer),
        document.buffer.title()
    )
}

#[cfg(test)]
mod tests {
    use super::{Clipboard, builtin};

    #[test]
    fn pieces_are_only_returned_for_the_joined_text_they_were_copied_with() {
        let mut clipboard = Clipboard {
            system: None,
            memory: None,
            pieces: None,
        };
        clipboard.set_with_pieces("a\nb".into(), Some(vec!["a".into(), "b".into()]));
        assert_eq!(
            clipboard.pieces_for("a\nb"),
            Some(["a".to_owned(), "b".to_owned()].as_slice())
        );
        assert_eq!(clipboard.pieces_for("other"), None);
        // A plain copy forgets the pieces.
        clipboard.set("a\nb".into());
        assert_eq!(clipboard.pieces_for("a\nb"), None);
    }

    #[test]
    fn set_language_overrides_the_file_name_until_detect_is_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.zzz");
        std::fs::write(&path, "x\n").unwrap();
        let mut app = super::App::for_tests(vec![path]);
        assert!(app.documents[0].language(&app.config.languages).is_none());
        assert!(app.toggle_lsp().is_err(), "no language, so no server to toggle");

        app.set_language(Some("go".into())).unwrap();
        let (name, rule) = app.documents[0].language(&app.config.languages).unwrap();
        assert_eq!(name, "go");
        assert!(rule.editing.indent_style.is_some(), "go's built-in settings apply");

        assert!(app.set_language(Some("no-such-language".into())).is_err());
        app.set_language(None).unwrap();
        assert!(app.documents[0].language(&app.config.languages).is_none());
    }

    #[test]
    fn read_only_report_refuses_edits_but_still_copies() {
        let mut app =
            super::App::report("Report".into(), "guide.md".into(), "hello\n".into()).unwrap();
        app.run([builtin("edit:select_all")]);
        app.run([builtin("edit:delete")]);
        app.run([builtin("edit:cut")]);
        app.run([builtin("edit:tab")]);
        assert_eq!(app.buffer().text().to_string(), "hello\n");
        app.run([builtin("edit:copy")]);
        assert_eq!(app.clipboard.memory.as_deref(), Some("hello\n"));
    }
}
