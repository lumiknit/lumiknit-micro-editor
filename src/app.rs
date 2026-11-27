use crate::{
    buffer::{Buffer, Direction, Edit, Selection},
    config::{self, Config, StatusItem},
    edit::ChangeSet,
    keymap::{COMMANDS, Command, Key, Prefix},
    layout::{LineNumbers, View, ViewOptions},
    lsp::{self, Lsp},
    navigation::{History, Location},
    search,
    syntax::{Syntax, install::Store},
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ropey::Rope;
use std::{
    collections::{BTreeSet, VecDeque},
    env, fs,
    ops::Range,
    path::{Path, PathBuf},
    process::Command as ProcessCommand,
    rc::Rc,
    time::{Duration, Instant},
};
use unicode_segmentation::UnicodeSegmentation;

struct Document {
    id: usize,
    buffer: Buffer,
    view: View,
    syntax: Option<Syntax>,
}

impl Document {
    fn new(id: usize, buffer: Buffer) -> Self {
        Self {
            id,
            buffer,
            view: View::default(),
            syntax: None,
        }
    }

    fn configure(&mut self, store: &Store, config: &Config) -> Result<(), String> {
        self.syntax = None;
        let language = self
            .buffer
            .path
            .as_deref()
            .and_then(|path| config.languages.for_path(path));
        let editor = config.settings.editor.editing();
        let editing = match language {
            Some(rule) => rule.editing(editor),
            None => editor,
        };
        self.buffer.configure_editing(editing);
        if let Some(rule) = language
            && let Some(name) = rule.grammar.as_deref()
            && let Some(loaded) = store.load(name, rule.highlights.as_deref())?
        {
            self.syntax = Some(Syntax::new(
                loaded,
                self.buffer.text(),
                self.buffer.version(),
                &config.theme,
            )?);
            if name == "markdown"
                && let Some(inline) = store.load("markdown_inline", None)?
                && let Some(syntax) = &mut self.syntax
            {
                syntax.set_markdown_inline(inline, &config.theme)?;
            }
        }
        Ok(())
    }
}

pub struct App {
    documents: Vec<Document>,
    active: usize,
    next_document_id: usize,
    pub message: String,
    pub popup: Option<Popup>,
    pub search: Option<search::Search>,
    pub quit: bool,
    pub redraw: bool,
    config: Config,
    config_path: PathBuf,
    pending: Option<Prefix>,
    commands: VecDeque<Command>,
    clipboard: Clipboard,
    store: Store,
    lsp: Lsp,
    navigation: History,
    click: Option<Click>,
    drag: Option<MouseSelection>,
}

struct Click {
    cell: (u16, u16),
    position: usize,
    at: Instant,
    count: u8,
}

#[derive(Clone, Copy)]
enum SelectionUnit {
    Character,
    Word,
    Line,
}

impl SelectionUnit {
    fn range(self, text: &Rope, position: usize) -> Range<usize> {
        if matches!(self, Self::Character) {
            return position..position;
        }
        let line = text.char_to_line(position);
        let start = text.line_to_char(line);
        if matches!(self, Self::Line) {
            return start..text.line_to_char(line + 1);
        }
        let contents = text.line(line).to_string();
        let mut start = start;
        for word in contents.trim_end_matches(['\r', '\n']).split_word_bounds() {
            let end = start + word.chars().count();
            if position < end {
                return start..end;
            }
            start = end;
        }
        position..position
    }
}

struct MouseSelection {
    unit: SelectionUnit,
    start: usize,
    origin: Range<usize>,
}

impl MouseSelection {
    fn extend(&self, text: &Rope, position: usize) -> Selection {
        let target = self.unit.range(text, position);
        if target.start < self.origin.start {
            Selection {
                anchor: self.origin.end,
                head: target.start,
            }
        } else {
            Selection {
                anchor: self.origin.start,
                head: target.end,
            }
        }
    }
}

pub enum Popup {
    Menu {
        kind: Menu,
        input: String,
        selected: usize,
    },
    Text {
        kind: Prompt,
        input: String,
    },
    Confirm(Confirm),
    Keys(Rc<[String]>),
}

pub enum Menu {
    Palette,
    Goto {
        root: PathBuf,
        targets: Vec<GotoTarget>,
    },
    Buffers,
    Help,
    Definitions {
        targets: Vec<lsp::Target>,
    },
    Diagnostics {
        encoding: lsp::Encoding,
        items: Rc<Vec<lsp_types::Diagnostic>>,
    },
}

pub enum GotoTarget {
    Buffer(usize),
    File(PathBuf),
}

#[derive(Clone, Copy)]
pub enum GotoInput<'a> {
    File(&'a str),
    Command(&'a str),
    Line { file: &'a str, number: &'a str },
}

impl<'a> GotoInput<'a> {
    fn parse(input: &'a str) -> Self {
        if let Some(command) = input.strip_prefix('>') {
            Self::Command(command.trim_start())
        } else if let Some((file, number)) = input.rsplit_once(':')
            && !(cfg!(windows) && file.len() == 1 && file.as_bytes()[0].is_ascii_alphabetic())
        {
            Self::Line { file, number }
        } else {
            Self::File(input)
        }
    }

    fn query(self) -> &'a str {
        match self {
            Self::File(query) | Self::Command(query) => query,
            Self::Line { file, .. } => file,
        }
    }

    fn same_results(self, other: Self) -> bool {
        matches!(self, Self::Command(_)) == matches!(other, Self::Command(_))
            && self.query() == other.query()
    }
}

pub struct MenuItem {
    index: usize,
    pub text: String,
    pub shortcut: Option<String>,
}

pub enum Prompt {
    Open,
    SaveAs,
    GotoLine,
    Replace,
}

#[derive(Clone, Copy)]
pub enum Confirm {
    Quit,
    CloseBuffer,
    Reload,
    Overwrite,
}

impl Prompt {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Open => "Open file",
            Self::SaveAs => "Save file as",
            Self::GotoLine => "Go to line",
            Self::Replace => "Replace · s/pattern/replacement/g",
        }
    }
}

impl Confirm {
    pub fn label(self) -> &'static str {
        match self {
            Self::Quit => "Quit and discard unsaved changes?",
            Self::CloseBuffer => "Close buffer with unsaved changes?",
            Self::Reload => "Reload and discard local changes?",
            Self::Overwrite => "Overwrite the file on disk?",
        }
    }
}

impl Menu {
    pub fn goto_input<'a>(&self, input: &'a str) -> Option<GotoInput<'a>> {
        matches!(self, Self::Goto { .. }).then(|| GotoInput::parse(input))
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Palette => "Command palette",
            Self::Goto { .. } => "Go to file or buffer",
            Self::Buffers => "Switch buffer",
            Self::Help => "Key bindings",
            Self::Definitions { .. } => "Definitions",
            Self::Diagnostics { .. } => "Diagnostics",
        }
    }
}

struct Clipboard {
    system: Option<arboard::Clipboard>,
    memory: Option<String>,
}

impl Clipboard {
    fn new() -> Self {
        Self {
            system: arboard::Clipboard::new().ok(),
            memory: None,
        }
    }

    fn set(&mut self, text: String) {
        if let Some(system) = self.system.as_mut()
            && system.set_text(text.clone()).is_err()
        {
            self.system = None;
        }
        self.memory = Some(text);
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
        let config_path = config::path();
        let (config, message) = match Config::load(&config_path) {
            Ok(config) => (config, String::new()),
            Err(error) => (Config::defaults()?, format!("Configuration: {error}")),
        };
        let mut app = Self {
            documents: Vec::new(),
            active: 0,
            next_document_id: 0,
            message,
            popup: None,
            search: None,
            quit: false,
            redraw: false,
            config,
            config_path,
            pending: None,
            commands: VecDeque::new(),
            clipboard: Clipboard::new(),
            store: Store::new(),
            lsp: Lsp::default(),
            navigation: History::default(),
            click: None,
            drag: None,
        };
        for path in paths {
            app.open(&path)?;
        }
        app.active = 0;
        if app.documents.is_empty() {
            app.add_document(Buffer::new(None).map_err(|error| error.to_string())?);
        }
        Ok(app)
    }

    pub fn buffer(&self) -> &Buffer {
        &self.documents[self.active].buffer
    }

    fn buffer_mut(&mut self) -> &mut Buffer {
        &mut self.documents[self.active].buffer
    }

    pub fn view_parts(
        &mut self,
    ) -> (
        &Buffer,
        &mut View,
        &ViewOptions,
        Option<&mut Syntax>,
        Option<&search::Search>,
    ) {
        let document = &mut self.documents[self.active];
        (
            &document.buffer,
            &mut document.view,
            &self.config.settings.view,
            document.syntax.as_mut(),
            self.search.as_ref(),
        )
    }

    fn open(&mut self, path: &Path) -> Result<(), String> {
        let path = resolve_path(path)?;
        if let Some(index) = self
            .documents
            .iter()
            .position(|document| document.buffer.path.as_ref() == Some(&path))
        {
            self.active = index;
            return Ok(());
        }
        let buffer = Buffer::new(Some(path.clone()))
            .map_err(|error| format!("{}: {error}", path.display()))?;
        if self.documents.len() == 1 && self.buffer().path.is_none() && !self.buffer().dirty() {
            self.documents.clear();
        }
        self.add_document(buffer);
        self.navigation
            .reopen(self.documents[self.active].id, &path);
        self.attach_lsp(self.active);
        Ok(())
    }

    fn add_document(&mut self, buffer: Buffer) {
        self.active = self.documents.len();
        self.documents
            .push(Document::new(self.next_document_id, buffer));
        self.next_document_id += 1;
        self.refresh_document_settings();
    }

    fn location(&self) -> Location {
        let document = &self.documents[self.active];
        Location {
            document: document.id,
            path: document.buffer.path.clone(),
            offset: document.buffer.selections()[0].head,
        }
    }

    fn record_jump(&mut self, previous: Location) {
        let active = &self.documents[self.active];
        if active.id != previous.document || active.buffer.selections()[0].head != previous.offset {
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
        self.active = index;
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
                self.active = index;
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
            if self.documents[self.active].id == previous.document && offset == previous.offset {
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
        let buffer = &self.documents[index].buffer;
        if let Some(path) = &buffer.path
            && let Some(rule) = self.config.languages.for_path(path)
            && let Some(config) = &rule.lsp
            && let Err(error) = self.lsp.attach(path, config, buffer.text())
        {
            self.message = error;
        }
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

    pub fn diagnostics(&self) -> Option<(lsp::Encoding, Rc<Vec<lsp_types::Diagnostic>>)> {
        self.lsp.diagnostics(self.buffer().path.as_deref()?)
    }

    pub fn poll_lsp(&mut self) -> bool {
        let events = self.lsp.poll();
        let changed = !events.is_empty();
        for event in events {
            match event {
                lsp::Event::Error(error) => self.message = error,
                lsp::Event::Definition(origin, result) if self.at_origin(&origin) => match result {
                    Err(error) => self.message = format!("LSP: {error}"),
                    Ok(targets) if targets.is_empty() => {
                        self.message = "No definition found".into()
                    }
                    Ok(mut targets) if targets.len() == 1 => {
                        self.message.clear();
                        if let Err(error) = self.jump_to_definition(&targets.remove(0)) {
                            self.message = error;
                        }
                    }
                    Ok(targets) => {
                        self.message.clear();
                        self.menu(Menu::Definitions { targets });
                    }
                },
                lsp::Event::Definition(..) | lsp::Event::DiagnosticsChanged => {}
            }
        }
        changed
    }

    fn at_origin(&self, origin: &lsp::Origin) -> bool {
        self.search.is_none()
            && self.popup.is_none()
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
        let previous_index = self.active;
        self.open(&target.path)?;
        let Some(offset) = target
            .encoding
            .offset(self.buffer().text(), target.position)
        else {
            self.active = previous_index;
            return Err("Definition position is outside the file".into());
        };
        if self.documents[self.active].id != previous.document || offset != previous.offset {
            self.set_cursor(offset);
            self.record_jump(previous);
        }
        Ok(())
    }

    pub fn key(&mut self, event: KeyEvent) {
        self.click = None;
        self.drag = None;
        self.message.clear();
        if self.search.is_some() {
            self.search_key(event);
            return;
        }
        if let Some(prefix) = self.pending.take() {
            self.popup = None;
            if event.code == KeyCode::Backspace {
                return;
            }
            if event.code == KeyCode::Esc {
                if let Some(action) = prefix.action(self.buffer().has_selection()) {
                    self.run(action.commands().iter().copied());
                }
                return;
            }
            if self.resolve_key(Some(&prefix), event.into()) {
                return;
            }
        }
        if self.popup.is_some() {
            self.popup_key(event);
            return;
        }
        if self.resolve_key(None, event.into()) {
            return;
        }
        if let KeyCode::Char(ch) = event.code
            && !ch.is_control()
            && (event.modifiers - KeyModifiers::SHIFT).is_empty()
        {
            let limit = self.config.settings.editor.undo_limit;
            self.edit_buffer(|buffer, _| buffer.type_character(ch, limit));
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

    pub fn mouse(&mut self, event: MouseEvent, position: Option<usize>) {
        if self.popup.is_some() || self.search.is_some() {
            return;
        }
        let document = &mut self.documents[self.active];
        let drag = match event.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.click = None;
                self.drag = None;
                let lines = self.config.settings.ui.mouse.scroll_lines;
                if lines > 0 {
                    document.buffer.break_group();
                    document.view.scroll(
                        &document.buffer,
                        event.kind == MouseEventKind::ScrollDown,
                        lines,
                        self.config.settings.view.wrap,
                    );
                    self.message.clear();
                }
                return;
            }
            MouseEventKind::Down(MouseButton::Left)
                if event
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !event.modifiers.contains(KeyModifiers::SHIFT) =>
            {
                self.click = None;
                self.drag = None;
                if let Some(position) = position {
                    document.buffer.add_cursor_at(position);
                    document.view.detach_cursor();
                    self.message.clear();
                }
                return;
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let previous = self.click.take();
                self.drag = position.map(|position| {
                    if event.modifiers.contains(KeyModifiers::SHIFT) {
                        let anchor = document.buffer.selections()[0].anchor;
                        return MouseSelection {
                            unit: SelectionUnit::Character,
                            start: position,
                            origin: anchor..anchor,
                        };
                    }
                    let cell = (event.column, event.row);
                    let at = Instant::now();
                    let count = previous
                        .filter(|click| {
                            click.cell == cell
                                && click.position == position
                                && at.duration_since(click.at) <= Duration::from_millis(500)
                        })
                        .map_or(1, |click| click.count + 1);
                    self.click = (count < 3).then_some(Click {
                        cell,
                        position,
                        at,
                        count,
                    });
                    let unit = match count {
                        2 => SelectionUnit::Word,
                        3 => SelectionUnit::Line,
                        _ => SelectionUnit::Character,
                    };
                    MouseSelection {
                        unit,
                        start: position,
                        origin: unit.range(document.buffer.text(), position),
                    }
                });
                self.drag.as_ref()
            }
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left) => {
                self.drag.as_ref()
            }
            _ => None,
        };
        if let (Some(drag), Some(position)) = (drag, position) {
            if position != drag.start {
                self.click = None;
            }
            let selection = drag.extend(document.buffer.text(), position);
            document.buffer.set_selections(vec![selection]);
            document.view.detach_cursor();
            self.message.clear();
        }
        if event.kind == MouseEventKind::Up(MouseButton::Left) {
            self.drag = None;
        }
    }

    fn focus_cursor(&mut self) {
        self.documents[self.active].view.focus_cursor();
    }

    fn resolve_key(&mut self, prefix: Option<&Prefix>, key: Key) -> bool {
        let selected = self.buffer().has_selection();
        let Some(next) = self.config.keymap.advance(prefix, key) else {
            return false;
        };
        let Some(action) = next.action(selected) else {
            return false;
        };
        if let Some(hints) = &action.hints {
            self.buffer_mut().break_group();
            self.popup = Some(Popup::Keys(Rc::clone(hints)));
            self.pending = Some(next);
        } else {
            self.run(action.commands().iter().copied());
        }
        true
    }

    pub fn paste(&mut self, text: &str) {
        self.message.clear();
        if let Some(mut search) = self.search.take() {
            search
                .input
                .extend(text.chars().filter(|ch| !ch.is_control()));
            search.refresh(self.buffer());
            self.search = Some(search);
            self.focus_cursor();
            return;
        }
        match self.popup.as_mut() {
            Some(Popup::Menu {
                input, selected, ..
            }) => {
                input.extend(text.chars().filter(|ch| !ch.is_control()));
                *selected = 0;
            }
            Some(Popup::Text { input, .. }) => {
                input.extend(text.chars().filter(|ch| !ch.is_control()))
            }
            Some(_) => {}
            None => self.insert_text(text),
        }
    }

    fn insert_text(&mut self, text: &str) {
        let limit = self.config.settings.editor.undo_limit;
        self.edit_buffer(|buffer, _| buffer.type_text(text, Edit::Command, limit));
    }

    fn edit_buffer(
        &mut self,
        edit: impl FnOnce(&mut Buffer, Option<&Syntax>) -> Option<ChangeSet>,
    ) {
        let document = &mut self.documents[self.active];
        document.view.focus_cursor();
        if let Some(change) = edit(&mut document.buffer, document.syntax.as_ref()) {
            self.navigation.apply_change(document.id, &change);
            document.view.apply_change(&change);
            if let Some(syntax) = &mut document.syntax {
                syntax.update(&change, document.buffer.text());
            }
            if let Some(path) = &document.buffer.path {
                self.lsp.change(path, &change, document.buffer.text());
            }
        }
    }

    pub fn shortcut(&self, command: Command) -> Option<&str> {
        self.config
            .keymap
            .shortcut(command, self.buffer().has_selection())
    }

    pub fn status_items(&self) -> (&[StatusItem], &[StatusItem]) {
        (
            &self.config.settings.ui.status_bar_left,
            &self.config.settings.ui.status_bar_right,
        )
    }

    pub fn menu_items(&self, menu: &Menu, input: &str) -> Vec<MenuItem> {
        let goto = menu.goto_input(input);
        let input = goto.map_or(input, GotoInput::query);
        if matches!(goto, Some(GotoInput::Line { file: "", .. })) {
            return Vec::new();
        }
        let palette = matches!(menu, Menu::Palette) || matches!(goto, Some(GotoInput::Command(_)));
        let items: Vec<_> = match if palette { &Menu::Palette } else { menu } {
            Menu::Palette => COMMANDS
                .iter()
                .map(|(_, label, _)| (*label).to_owned())
                .collect(),
            Menu::Help => self.config.keymap.help_rows(),
            Menu::Definitions { targets, .. } => targets
                .iter()
                .map(|target| format!("{}:{}", target.path.display(), target.position.line + 1))
                .collect(),
            Menu::Diagnostics { items, .. } => items
                .iter()
                .map(|diagnostic| {
                    format!(
                        "{}:{} {} {}",
                        diagnostic.range.start.line + 1,
                        diagnostic.range.start.character + 1,
                        lsp::severity(diagnostic.severity),
                        diagnostic.message.lines().next().unwrap_or_default(),
                    )
                })
                .collect(),
            Menu::Goto { root, targets } => targets
                .iter()
                .map(|target| {
                    let (path, dirty) = match target {
                        GotoTarget::Buffer(index) => {
                            let buffer = &self.documents[*index].buffer;
                            (buffer.path.as_deref(), buffer.dirty())
                        }
                        GotoTarget::File(path) => (Some(path.as_path()), false),
                    };
                    let title = path
                        .map(|path| path.strip_prefix(root).unwrap_or(path).to_string_lossy())
                        .unwrap_or_else(|| "[scratch]".into());
                    if dirty {
                        format!("{title} *")
                    } else {
                        title.into_owned()
                    }
                })
                .collect(),
            Menu::Buffers => self
                .documents
                .iter()
                .map(|document| {
                    let marker = if document.buffer.dirty() { " *" } else { "" };
                    format!("{}{marker}", document.buffer.title())
                })
                .collect(),
        };
        let input = input.to_lowercase();
        let input = if matches!(menu, Menu::Help) {
            input
                .replace("ctrl+", "⌃")
                .replace("alt+", "⌥")
                .replace("shift+", "⇧")
                .replace("super+", "⌘")
        } else {
            input
        };
        let input: Vec<_> = input.chars().collect();
        let exact_file = match goto {
            Some(GotoInput::File(file) | GotoInput::Line { file, .. }) => Some(file),
            _ => None,
        };
        let mut matches: Vec<_> = items
            .into_iter()
            .enumerate()
            .filter_map(|(index, item)| {
                fuzzy_score(&item, &input).map(|score| (score, index, item))
            })
            .collect();
        matches.sort_by_key(|(score, index, label)| {
            let non_exact = exact_file
                .is_some_and(|file| label != file && label.strip_suffix(" *") != Some(file));
            (non_exact, *score, *index)
        });
        matches
            .into_iter()
            .map(|(_, index, text)| MenuItem {
                index,
                text,
                shortcut: palette
                    .then(|| self.shortcut(COMMANDS[index].2))
                    .flatten()
                    .map(str::to_owned),
            })
            .collect()
    }

    fn popup_key(&mut self, event: KeyEvent) {
        let Some(mut popup) = self.popup.take() else {
            return;
        };
        if event.code == KeyCode::Esc {
            self.commands.clear();
            return;
        }
        if event.code == KeyCode::Char('v') && event.modifiers == KeyModifiers::CONTROL {
            self.popup = Some(popup);
            if let Some(text) = self.clipboard.get() {
                self.paste(&text);
            }
            return;
        }
        match &mut popup {
            Popup::Menu {
                kind,
                input,
                selected,
            } => match event.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down => {
                    *selected =
                        (*selected + 1).min(self.menu_items(kind, input).len().saturating_sub(1))
                }
                KeyCode::Enter => {
                    let item = self
                        .menu_items(kind, input)
                        .get(*selected)
                        .map(|item| item.index);
                    if let Menu::Goto { root, targets } = kind {
                        let result = match GotoInput::parse(input) {
                            GotoInput::Command(_) => {
                                if let Some(index) = item {
                                    self.run([COMMANDS[index].2]);
                                    return;
                                }
                                Ok(false)
                            }
                            GotoInput::File(file) => {
                                self.goto_target(root, targets, item, file, None)
                            }
                            GotoInput::Line { file, number } => {
                                line_number(number).and_then(|line| {
                                    self.goto_target(root, targets, item, file, Some(line))
                                })
                            }
                        };
                        match result {
                            Ok(true) => {
                                self.run([]);
                                return;
                            }
                            Ok(false) => {}
                            Err(error) => self.message = error,
                        }
                        self.popup = Some(popup);
                        return;
                    }
                    if let Some(index) = item {
                        match kind {
                            Menu::Palette => {
                                self.run([COMMANDS[index].2]);
                                return;
                            }
                            Menu::Buffers => {
                                self.switch_buffer(index, None);
                                self.run([]);
                                return;
                            }
                            Menu::Goto { .. } | Menu::Help => {}
                            Menu::Definitions { targets } => {
                                match self.jump_to_definition(&targets[index]) {
                                    Ok(()) => {
                                        self.run([]);
                                        return;
                                    }
                                    Err(error) => self.message = error,
                                }
                            }
                            Menu::Diagnostics { encoding, items } => {
                                if let Some(offset) =
                                    encoding.offset(self.buffer().text(), items[index].range.start)
                                {
                                    let previous = self.location();
                                    self.set_cursor(offset);
                                    self.record_jump(previous);
                                    self.message = items[index]
                                        .message
                                        .lines()
                                        .next()
                                        .unwrap_or_default()
                                        .to_owned();
                                    self.run([]);
                                    return;
                                }
                                self.message = "Diagnostic position is outside the file".into();
                            }
                        }
                    }
                }
                _ => {
                    let previous = kind.goto_input(input).map(|_| input.clone());
                    if edit_prompt(input, event) {
                        let same_results = previous.as_deref().is_some_and(|previous| {
                            GotoInput::parse(previous).same_results(GotoInput::parse(input))
                        });
                        if !same_results {
                            *selected = 0;
                        }
                    }
                }
            },
            Popup::Text { kind, input } => {
                if event.code == KeyCode::Enter {
                    let result = match kind {
                        Prompt::Open => self.open_file(Path::new(input), None),
                        Prompt::SaveAs => self.save_as(input),
                        Prompt::Replace => self.replace(input),
                        Prompt::GotoLine => line_number(input).map(|line| {
                            self.finish_jump(self.location(), Some(line));
                        }),
                    };
                    if let Err(error) = result {
                        self.message = error;
                        self.popup = Some(popup);
                    } else {
                        self.run([]);
                    }
                    return;
                }
                edit_prompt(input, event);
            }
            Popup::Confirm(kind) => match event.code {
                KeyCode::Char('s') if matches!(kind, Confirm::CloseBuffer) => {
                    match self
                        .require_path()
                        .and_then(|path| self.save_current(path, false))
                        .and_then(|()| self.close_buffer())
                    {
                        Ok(()) => self.run([]),
                        Err(error) => {
                            self.message = error;
                            self.popup = Some(popup);
                        }
                    }
                    return;
                }
                KeyCode::Char('y') => {
                    if let Err(error) = self.confirm(*kind) {
                        self.message = error;
                        self.commands.clear();
                    } else {
                        self.run([]);
                    }
                    return;
                }
                KeyCode::Char('n') | KeyCode::Backspace => {
                    self.commands.clear();
                    return;
                }
                _ => {}
            },
            Popup::Keys(_) => return,
        }
        self.popup = Some(popup);
    }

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
                GotoTarget::File(path) => self.open_file(path, line)?,
            }
        } else if !file.is_empty() {
            let path = Path::new(file);
            let path = if path.is_absolute() || path.starts_with("~") {
                resolve_path(path)?
            } else {
                resolve_path(&root.join(path))?
            };
            if !path.is_file() {
                return Err(format!("File not found: {}", path.display()));
            }
            self.open_file(&path, line)?;
        } else if line.is_some() {
            self.finish_jump(self.location(), line);
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    fn search_key(&mut self, event: KeyEvent) {
        let Some(mut search) = self.search.take() else {
            return;
        };
        match event.code {
            KeyCode::Esc => {
                let selections = search.into_selections();
                if !selections.is_empty() {
                    self.buffer_mut().set_selections(selections);
                }
                self.focus_cursor();
                self.run([]);
                return;
            }
            KeyCode::Enter if event.modifiers.contains(KeyModifiers::SHIFT) => search.pick_all(),
            KeyCode::Char('a') if event.modifiers == KeyModifiers::CONTROL => search.pick_all(),
            KeyCode::Enter => search.advance(true),
            KeyCode::Tab => search.advance(false),
            KeyCode::Char('v') if event.modifiers == KeyModifiers::CONTROL => {
                self.search = Some(search);
                if let Some(text) = self.clipboard.get() {
                    self.paste(&text);
                }
                return;
            }
            _ => {
                if edit_prompt(&mut search.input, event) {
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
        self.message = format!("{count} replacements");
        Ok(())
    }

    fn run<I>(&mut self, commands: I)
    where
        I: IntoIterator<Item = Command>,
        I::IntoIter: DoubleEndedIterator,
    {
        for command in commands.into_iter().rev() {
            self.commands.push_front(command);
        }
        while !self.quit && self.popup.is_none() && self.search.is_none() {
            let Some(command) = self.commands.pop_front() else {
                break;
            };
            if !matches!(command, Command::Backspace) {
                self.buffer_mut().break_group();
            }
            if let Err(error) = self.execute(command) {
                self.message = error;
                self.commands.clear();
            }
        }
    }

    fn execute(&mut self, command: Command) -> Result<(), String> {
        use Command::*;
        let undo_limit = self.config.settings.editor.undo_limit;
        match command {
            Move(direction, extend) => {
                let previous = (!extend && matches!(direction, Direction::Start | Direction::End))
                    .then(|| self.location());
                let width = self.documents[self.active].view.text_width;
                let wrap = (self.config.settings.view.wrap && width > 0).then_some(width);
                self.buffer_mut().move_cursor(direction, extend, wrap);
                self.focus_cursor();
                if let Some(previous) = previous {
                    self.record_jump(previous);
                }
            }
            AddCursor(direction) => {
                self.buffer_mut().add_cursor(direction);
                self.focus_cursor();
            }
            SelectAll => {
                let end = self.buffer().text().len_chars();
                self.buffer_mut().set_selections(vec![Selection {
                    anchor: 0,
                    head: end,
                }]);
                self.focus_cursor();
            }
            SmartExpand => {
                let document = &mut self.documents[self.active];
                let Some(syntax) = &mut document.syntax else {
                    return Err("Tree-sitter grammar unavailable for this buffer".into());
                };
                let selections = document
                    .buffer
                    .selections()
                    .iter()
                    .copied()
                    .map(|selection| {
                        syntax
                            .expand(document.buffer.text(), selection.range())
                            .map_or(selection, |range| {
                                if selection.anchor <= selection.head {
                                    Selection {
                                        anchor: range.start,
                                        head: range.end,
                                    }
                                } else {
                                    Selection {
                                        anchor: range.end,
                                        head: range.start,
                                    }
                                }
                            })
                    })
                    .collect();
                document.buffer.set_selections(selections);
                document.view.focus_cursor();
            }
            SingleCursor => {
                let head = self.buffer().selections()[0].head;
                self.buffer_mut()
                    .set_selections(vec![Selection::cursor(head)]);
                self.focus_cursor();
            }
            Copy | Cut => {
                if let Some(text) = self.buffer().selected_text() {
                    self.clipboard.set(text);
                    if matches!(command, Cut) {
                        self.edit_buffer(|buffer, _| buffer.cut_selection(undo_limit));
                    }
                }
            }
            Paste => {
                if let Some(text) = self.clipboard.get() {
                    self.insert_text(&text);
                }
            }
            Backspace => self.edit_buffer(|buffer, _| buffer.delete(true, undo_limit)),
            Delete => self.edit_buffer(|buffer, _| buffer.delete(false, undo_limit)),
            Enter => self.edit_buffer(|buffer, syntax| {
                buffer.enter(undo_limit, |text, position| {
                    syntax.is_none_or(|syntax| syntax.is_code_at(text, position))
                })
            }),
            Tab => self.edit_buffer(|buffer, _| buffer.tab(undo_limit)),
            IndentLines | UnindentLines => self.edit_buffer(|buffer, _| {
                buffer.indent_lines(matches!(command, UnindentLines), undo_limit)
            }),
            ShowIndentation => self.message = self.buffer().indentation().label(),
            Undo => self.edit_buffer(|buffer, _| buffer.history(false)),
            Redo => self.edit_buffer(|buffer, _| buffer.history(true)),
            Palette => self.menu(Menu::Palette),
            Search => {
                self.search = Some(search::Search::new(self.buffer()));
            }
            Replace => self.prompt(Prompt::Replace),
            GotoPalette => {
                let (root, files) = workspace_files()?;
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
                            .filter(|path| seen.insert(path.clone()))
                            .map(GotoTarget::File),
                    )
                    .collect();
                self.menu(Menu::Goto { root, targets });
            }
            Help => self.menu(Menu::Help),
            Buffers => self.menu(Menu::Buffers),
            NextBuffer => self.switch_buffer((self.active + 1) % self.documents.len(), None),
            PreviousBuffer => {
                let index = self
                    .active
                    .checked_sub(1)
                    .unwrap_or(self.documents.len() - 1);
                self.switch_buffer(index, None);
            }
            CloseBuffer => {
                if self.buffer().dirty() {
                    self.popup = Some(Popup::Confirm(Confirm::CloseBuffer));
                } else {
                    self.close_buffer()?;
                }
            }
            Definition => {
                let path = self.require_path()?;
                let buffer = &self.documents[self.active].buffer;
                self.lsp
                    .definition(&path, buffer.selections()[0].head, buffer.text())?;
                self.message = "Finding definition…".into();
            }
            JumpBack => self.traverse_history(false)?,
            JumpForward => self.traverse_history(true)?,
            Diagnostics => {
                if let Some((encoding, items)) = self.diagnostics() {
                    self.menu(Menu::Diagnostics { encoding, items });
                } else {
                    self.message = "No diagnostics for this buffer".into();
                }
            }
            RestartLsp => {
                self.message = "Language servers restarted".into();
                self.restart_lsp();
            }
            Open => self.prompt(Prompt::Open),
            Save => {
                if let Some(path) = self.buffer().path.clone() {
                    self.save_current(path, false)?;
                } else {
                    self.prompt(Prompt::SaveAs);
                }
            }
            SaveAs => self.prompt(Prompt::SaveAs),
            SaveAll | SaveAllQuit => {
                self.save_all()?;
                if matches!(command, SaveAllQuit) {
                    self.quit = true;
                }
            }
            CheckFile => {
                let changed = self
                    .buffer()
                    .disk_changed()
                    .map_err(|error| error.to_string())?;
                self.message = if changed {
                    "File changed on disk"
                } else {
                    "No external changes"
                }
                .into();
            }
            ReloadFile => {
                self.require_path()?;
                if self.buffer().dirty() {
                    self.popup = Some(Popup::Confirm(Confirm::Reload));
                } else {
                    self.reload_file()?;
                }
            }
            OverwriteFile => {
                self.require_path()?;
                self.popup = Some(Popup::Confirm(Confirm::Overwrite));
            }
            ReloadConfig => {
                let config = Config::load(&self.config_path)?;
                self.message = "Configuration reloaded".into();
                for document in &mut self.documents {
                    document
                        .buffer
                        .trim_history(config.settings.editor.undo_limit);
                    if let Err(error) = document.configure(&self.store, &config) {
                        self.message = format!("Configuration reloaded. Tree-sitter: {error}");
                    }
                }
                self.config = config;
                self.pending = None;
                self.restart_lsp();
            }
            Redraw => self.redraw = true,
            FocusCursor => self.focus_cursor(),
            ToggleWrap => self.config.settings.view.wrap = !self.config.settings.view.wrap,
            CycleLineNumbers => {
                let numbers = &mut self.config.settings.view.line_numbers;
                *numbers = match *numbers {
                    LineNumbers::Absolute => LineNumbers::Relative,
                    LineNumbers::Relative => LineNumbers::Off,
                    LineNumbers::Off => LineNumbers::Absolute,
                };
            }
            GotoLine => self.prompt(Prompt::GotoLine),
            Quit => {
                if self
                    .documents
                    .iter()
                    .any(|document| document.buffer.dirty())
                {
                    self.popup = Some(Popup::Confirm(Confirm::Quit));
                } else {
                    self.quit = true;
                }
            }
        }
        Ok(())
    }

    fn menu(&mut self, kind: Menu) {
        self.popup = Some(Popup::Menu {
            kind,
            input: String::new(),
            selected: 0,
        });
    }

    fn prompt(&mut self, kind: Prompt) {
        self.popup = Some(Popup::Text {
            kind,
            input: String::new(),
        });
    }

    fn require_path(&self) -> Result<PathBuf, String> {
        self.buffer()
            .path
            .clone()
            .ok_or_else(|| "Buffer has no file path. Use Save File As.".into())
    }

    fn save_as(&mut self, input: &str) -> Result<(), String> {
        let path = resolve_path(Path::new(input))?;
        if self.documents.iter().enumerate().any(|(index, document)| {
            index != self.active && document.buffer.path.as_ref() == Some(&path)
        }) {
            return Err("File is already open in another buffer".into());
        }
        self.save_current(path, false)
    }

    fn save_current(&mut self, path: PathBuf, force: bool) -> Result<(), String> {
        let old_path = self.buffer().path.clone();
        let path_changed = old_path.as_ref() != Some(&path);
        self.buffer_mut()
            .save(path.clone(), force)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        self.message = format!("Saved {}", path.display());
        if path_changed {
            self.navigation
                .rename(self.documents[self.active].id, &path);
            if let Some(old_path) = old_path {
                self.lsp.close(&old_path);
            }
            self.refresh_document_settings();
            self.attach_lsp(self.active);
        }
        self.lsp
            .save(&path, self.documents[self.active].buffer.text());
        Ok(())
    }

    fn save_all(&mut self) -> Result<(), String> {
        if let Some(index) = self
            .documents
            .iter()
            .position(|document| document.buffer.dirty() && document.buffer.path.is_none())
        {
            self.active = index;
            return Err("An unsaved buffer has no path. Use Save File As.".into());
        }
        for (index, document) in self.documents.iter_mut().enumerate() {
            if !document.buffer.dirty() {
                continue;
            }
            let path = document.buffer.path.clone().expect("checked paths");
            if let Err(error) = document.buffer.save(path.clone(), false) {
                self.active = index;
                return Err(format!("{}: {error}", path.display()));
            }
            self.lsp.save(&path, document.buffer.text());
        }
        self.message = "Saved all buffers".into();
        Ok(())
    }

    fn confirm(&mut self, confirmation: Confirm) -> Result<(), String> {
        match confirmation {
            Confirm::Quit => self.quit = true,
            Confirm::CloseBuffer => self.close_buffer()?,
            Confirm::Reload => self.reload_file()?,
            Confirm::Overwrite => self.save_current(self.require_path()?, true)?,
        }
        Ok(())
    }

    fn reload_file(&mut self) -> Result<(), String> {
        let path = self.require_path()?;
        let new = Buffer::new(Some(path.clone())).map_err(|error| error.to_string())?;
        self.lsp.close(&path);
        self.documents[self.active] = Document::new(self.documents[self.active].id, new);
        self.message = "Reloaded file".into();
        self.refresh_document_settings();
        self.attach_lsp(self.active);
        Ok(())
    }

    fn close_buffer(&mut self) -> Result<(), String> {
        let scratch = if self.documents.len() == 1 {
            Some(Buffer::new(None).map_err(|error| error.to_string())?)
        } else {
            None
        };
        let document = self.documents.remove(self.active);
        if let Some(path) = &document.buffer.path {
            self.lsp.close(path);
        }
        if let Some(scratch) = scratch {
            self.add_document(scratch);
        } else {
            self.active = self.active.min(self.documents.len() - 1);
        }
        Ok(())
    }

    fn refresh_document_settings(&mut self) {
        if let Err(error) = self.documents[self.active].configure(&self.store, &self.config) {
            self.message = format!("Tree-sitter: {error}");
        }
    }
}

fn line_number(input: &str) -> Result<usize, String> {
    input
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|line| *line > 0)
        .ok_or_else(|| "Enter a positive line number".into())
}

pub(crate) fn resolve_path(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("Enter a file path".into());
    }
    let expanded = path
        .strip_prefix("~")
        .ok()
        .and_then(|rest| env::var_os("HOME").map(|home| PathBuf::from(home).join(rest)));
    let path = expanded.as_deref().unwrap_or(path);
    match fs::canonicalize(path) {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if fs::symlink_metadata(path).is_ok() {
                return Err(format!("{}: target does not exist", path.display()));
            }
            let name = path
                .file_name()
                .ok_or_else(|| "Enter a file path".to_owned())?;
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            fs::canonicalize(parent)
                .map(|parent| parent.join(name))
                .map_err(|error| format!("{}: {error}", path.display()))
        }
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn workspace_files() -> Result<(PathBuf, Vec<PathBuf>), String> {
    let current = env::current_dir().map_err(|error| error.to_string())?;
    let root = ProcessCommand::new("git")
        .arg("-C")
        .arg(&current)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| path_from_bytes(output.stdout.strip_suffix(b"\n").unwrap_or(&output.stdout)))
        .unwrap_or(current);
    if let Ok(output) = ProcessCommand::new("git")
        .arg("-C")
        .arg(&root)
        .args([
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .output()
        && output.status.success()
    {
        let files = output
            .stdout
            .split(|&byte| byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| root.join(path_from_bytes(path)))
            .filter(|path| path.is_file())
            .collect();
        return Ok((root, files));
    }
    let mut folders = vec![root.clone()];
    let mut files = Vec::new();
    while let Some(folder) = folders.pop() {
        let Ok(entries) = fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_file() {
                files.push(entry.path());
            } else if kind.is_dir() {
                let name = entry.file_name();
                if !name.to_string_lossy().starts_with('.')
                    && name != "target"
                    && name != "node_modules"
                {
                    folders.push(entry.path());
                }
            }
        }
    }
    files.sort_unstable();
    Ok((root, files))
}

#[cfg(unix)]
fn path_from_bytes(path: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(path))
}

#[cfg(not(unix))]
fn path_from_bytes(path: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(path).as_ref())
}

fn fuzzy_score(label: &str, input: &[char]) -> Option<usize> {
    if input.is_empty() {
        return Some(0);
    }
    let mut remaining = input.iter();
    let mut target = remaining.next()?;
    let mut start = None;
    for (position, ch) in label.to_lowercase().chars().enumerate() {
        if ch == *target {
            let first = *start.get_or_insert(position);
            if let Some(next) = remaining.next() {
                target = next;
            } else {
                return Some(first + (position - first) * 2);
            }
        }
    }
    None
}

fn edit_prompt(input: &mut String, event: KeyEvent) -> bool {
    match event.code {
        KeyCode::Backspace => {
            if let Some((offset, _)) = input.grapheme_indices(true).next_back() {
                input.truncate(offset);
            }
            true
        }
        KeyCode::Char(ch)
            if !ch.is_control() && (event.modifiers - KeyModifiers::SHIFT).is_empty() =>
        {
            input.push(ch);
            true
        }
        _ => false,
    }
}
