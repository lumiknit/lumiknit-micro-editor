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
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    time::Instant,
};
pub(crate) mod commands;
use commands::Cmd;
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
mod external;
mod save;
pub(crate) mod shell;
mod worker;
use document::Document;
use mouse::{Click, DragScroll, MouseSelection};
use save::PendingSave;
pub(crate) use save::SaveRequest;
use shell::ShellOptions;
mod panes;
mod popup;
use crate::popup::GotoTarget;
pub use crate::popup::{Body, Confirm, Doc, Item, Keys, List, Popup, Preview, Prompt, PromptKind};
pub(crate) use files::resolve_path;
pub use panes::{Edge, Hit, HitTarget, PaneRender};

mod close;
mod confirm;
mod edit;
mod explorer;
mod goto;
mod jumps;
mod keys;
mod lsp_control;
mod lsp_poll;
mod open;
mod reload;
mod run;
mod search_key;
mod status;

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
    workspace: files::Workspace,
    /// File previews of the popups. Behind a cell because rendering reads them through `&self`.
    previews: RefCell<popup::FilePreviews>,
    notices: VecDeque<Notice>,
    notices_hidden: bool,
    /// Languages that already got the missing-grammar notice this session.
    grammar_hints: BTreeSet<String>,
    click: Option<Click>,
    drag: Option<MouseSelection>,
    drag_scroll: Option<DragScroll>,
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
    /// A copy made without a selection: the text and one whole line per cursor. Only applies
    /// while the clipboard still holds that text.
    lines: Option<(String, Vec<String>)>,
}

impl Clipboard {
    fn new() -> Self {
        Self {
            system: arboard::Clipboard::new().ok(),
            memory: None,
            pieces: None,
            lines: None,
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
        self.lines = None;
        self.memory = Some(text);
    }

    /// Stores `text` as a copy made without a selection. `pieces` holds one line per cursor.
    fn set_line_copy(&mut self, text: String, pieces: Vec<String>) {
        self.set_with_pieces(text.clone(), None);
        self.lines = Some((text, pieces));
    }

    /// The pieces of a multi-selection copy, when `text` is still that copy's joined text.
    fn pieces_for(&self, text: &str) -> Option<&[String]> {
        self.pieces
            .as_ref()
            .filter(|(joined, _)| joined == text)
            .map(|(_, pieces)| pieces.as_slice())
    }

    /// The per-cursor lines of a line copy, when `text` is still that copy's text.
    fn line_pieces_for(&self, text: &str) -> Option<&[String]> {
        self.lines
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
        app.refresh_document_settings(0);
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
            workspace: files::Workspace::default(),
            previews: RefCell::default(),
            notices: VecDeque::new(),
            notices_hidden: false,
            grammar_hints: BTreeSet::new(),
            store: Store::new()?,
            lsp: Lsp::default(),
            lsp_overrides: BTreeMap::new(),
            navigation: History::default(),
            click: None,
            drag: None,
            drag_scroll: None,
        };
        if let Some((level, text)) = problem {
            app.notify(level, text);
        }
        if let Some(error) = app.config.theme_error.take() {
            app.notify(
                NoticeLevel::Error,
                format!("Theme: {error}. Using the default theme."),
            );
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
            if let Some(index) = self.document_index(path) {
                self.documents[index]
                    .buffer
                    .move_to_position(*line, *column);
            }
        }
        self.focus_cursor();
    }

    pub fn buffer(&self) -> &Buffer {
        self.pane_buffer(self.panes.active)
    }

    /// Whether any background work is running: the language server, a git or shell job, a
    /// goto-palette search, or a save.
    /// The next time background work needs the loop: a debounced diff, or a server's
    /// initialization timeout. Times that have passed are left out.
    pub fn background_deadline(&self) -> Option<Instant> {
        let now = Instant::now();
        self.git_deadline()
            .into_iter()
            .chain(self.lsp_deadline())
            .filter(|time| *time > now)
            .min()
    }

    pub fn background_busy(&self) -> bool {
        self.lsp_busy()
            || self.git_active()
            || self.shell_active()
            || self.grep_active()
            || self.pending_save.is_some()
    }

    /// The terminal window or tab title for the active buffer, such as `lu - main.rs`.
    pub fn window_title(&self) -> String {
        format!("lu - {}", self.buffer().short_title())
    }

    fn buffer_mut(&mut self) -> &mut Buffer {
        let index = self.active_document();
        if self.panes.showing_saved(self.panes.active)
            && let Some(saved) = self
                .panes
                .comparison
                .as_mut()
                .and_then(|comparison| comparison.saved.as_mut())
        {
            return saved;
        }
        &mut self.documents[index].buffer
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
mod tests;
