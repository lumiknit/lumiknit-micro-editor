use super::{App, Buffer, Rc, Selection, StatusItem, Syntax, commands::Cmd, lsp, search};
use crate::{
    diff::{Alignment, LineDiff},
    layout::{View, ViewOptions},
    pane::{Comparison, Pane, Split},
    theme::Theme,
};

pub struct Hit {
    pub pane: usize,
    pub target: HitTarget,
    /// Set when the pointer is on the edge of the text area, where a drag keeps scrolling.
    pub edge: Edge,
}

/// Which way a drag at this cell should scroll: `-1`, `0` or `1` on each axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Edge {
    pub dx: i8,
    pub dy: i8,
}

pub enum HitTarget {
    Editor(Option<usize>),
    Status(Option<StatusItem>),
    Search,
    Popup(Option<usize>),
}

pub struct PaneRender<'a> {
    pub buffer: &'a Buffer,
    pub view: &'a mut View,
    pub options: &'a ViewOptions,
    pub theme: &'a Theme,
    pub git_diff: Option<&'a LineDiff>,
    /// Diff against the saved text, shown for a modified buffer when there is no git diff.
    pub saved_diff: Option<&'a LineDiff>,
    pub document_id: usize,
    pub syntax: Option<&'a mut Syntax>,
    pub search: Option<&'a search::Search>,
    pub selections: &'a [Selection],
    pub aligned: Option<(&'a Alignment, usize)>,
}

impl App {
    pub fn split(&self) -> Option<Split> {
        self.panes.split
    }

    pub fn active_pane(&self) -> usize {
        self.panes.active
    }

    pub fn showing_saved(&self, pane: usize) -> bool {
        self.panes.showing_saved(pane)
    }

    pub fn pane_read_only(&self, pane: usize) -> bool {
        self.showing_saved(pane) || self.pane_buffer(pane).is_report()
    }

    pub(super) fn active_document(&self) -> usize {
        self.panes.entries[self.panes.active].document
    }

    pub fn pane_buffer(&self, pane: usize) -> &Buffer {
        // `showing_saved` is derived from the same field, so the saved buffer is present here.
        if self.panes.showing_saved(pane)
            && let Some(saved) = self
                .panes
                .comparison
                .as_ref()
                .and_then(|c| c.saved.as_ref())
        {
            return saved;
        }
        &self.documents[self.panes.entries[pane].document].buffer
    }

    pub fn pane_diagnostics(&self, pane: usize) -> Option<Rc<lsp::Diagnostics>> {
        if self.showing_saved(pane) {
            return None;
        }
        let minimum = self.config.settings.ui.diagnostics.minimum_severity;
        self.lsp
            .diagnostics(self.pane_buffer(pane).path.as_deref()?, minimum)
    }

    pub fn pane_render(&mut self, pane: usize) -> PaneRender<'_> {
        let options = &self.config.settings.view;
        let active = pane == self.panes.active;
        let search = active.then_some(self.search.as_ref()).flatten();
        if self.panes.showing_saved(pane) {
            // `showing_saved` is true only when `comparison.saved` is set. The `if let` form
            // cannot be used here: it makes the borrow checker reject the live path below.
            let comparison = self.panes.comparison.as_mut().unwrap();
            let buffer = comparison.saved.as_ref().unwrap();
            return PaneRender {
                buffer,
                view: &mut comparison.saved_view,
                options,
                theme: &self.config.theme,
                git_diff: None,
                saved_diff: None,
                document_id: self.documents[self.panes.entries[pane].document].id,
                search,
                syntax: comparison.saved_syntax.as_mut(),
                selections: buffer.selections(),
                aligned: comparison.alignment.as_ref().map(|a| (a, comparison.top)),
            };
        }
        let entry = &mut self.panes.entries[pane];
        let document = &mut self.documents[entry.document];
        let state = entry.views.entry(document.id).or_default();
        PaneRender {
            buffer: &document.buffer,
            view: &mut state.viewport,
            options,
            theme: &self.config.theme,
            git_diff: document.git.diff(),
            saved_diff: document
                .buffer
                .dirty()
                .then(|| document.git.saved_diff())
                .flatten(),
            document_id: document.id,
            syntax: document.syntax.as_mut(),
            search,
            selections: if active {
                document.buffer.selections()
            } else {
                state
                    .selections
                    .as_deref()
                    .unwrap_or_else(|| document.buffer.selections())
            },
            aligned: self
                .panes
                .comparison
                .as_ref()
                .and_then(|diff| diff.alignment.as_ref().map(|a| (a, diff.top))),
        }
    }

    pub(super) fn active_view(&mut self) -> &mut View {
        let pane = self.panes.active;
        if self.panes.showing_saved(pane)
            && let Some(comparison) = self.panes.comparison.as_mut()
        {
            return &mut comparison.saved_view;
        }
        let entry = &mut self.panes.entries[pane];
        &mut entry
            .views
            .entry(self.documents[entry.document].id)
            .or_default()
            .viewport
    }

    fn remember_selection(&mut self) {
        if self.documents.is_empty() || self.panes.showing_saved(self.panes.active) {
            return;
        }
        let entry = &mut self.panes.entries[self.panes.active];
        let document = &self.documents[entry.document];
        entry.views.entry(document.id).or_default().selections =
            Some(document.buffer.selections().to_vec());
    }

    pub(super) fn restore_selection(&mut self) {
        if self.panes.showing_saved(self.panes.active) {
            return;
        }
        let entry = &self.panes.entries[self.panes.active];
        let document = &mut self.documents[entry.document];
        if let Some(selections) = entry
            .views
            .get(&document.id)
            .and_then(|state| state.selections.as_ref())
        {
            document.buffer.set_selections(selections.clone());
        }
    }

    pub(super) fn focus_pane(&mut self, pane: usize) {
        if pane != self.panes.active && self.panes.split.is_some() {
            self.buffer_mut().break_group();
            self.remember_selection();
            self.panes.active = pane;
            self.restore_selection();
            self.click = None;
            self.drag = None;
        }
    }

    pub(super) fn select_document(&mut self, index: usize) {
        if index == self.active_document() && !self.panes.showing_saved(self.panes.active) {
            return;
        }
        if self.panes.comparison.is_some() {
            self.leave_comparison();
        }
        self.remember_selection();
        self.panes.entries[self.panes.active].document = index;
        let id = self.documents[index].id;
        self.recent.retain(|&other| other != id);
        self.recent.insert(0, id);
        self.restore_selection();
        self.drag = None;
    }

    pub(super) fn set_split(&mut self, split: Split) {
        if self.panes.split.is_none() {
            self.remember_selection();
            let document = self.active_document();
            let id = self.documents[document].id;
            let mut other = Pane {
                document,
                ..Pane::default()
            };
            other
                .views
                .insert(id, self.panes.entries[0].views[&id].clone());
            self.panes.entries[1] = other;
        }
        self.panes.split = Some(split);
    }

    pub(super) fn close_pane(&mut self) -> Result<(), String> {
        if self.panes.comparison.is_some() {
            self.leave_comparison();
        } else if self.panes.split.is_some() {
            let keep = 1 - self.panes.active;
            self.focus_pane(keep);
            self.panes.close(keep);
        } else {
            return Err("There is only one pane".into());
        }
        Ok(())
    }

    pub(super) fn leave_comparison(&mut self) {
        let keep = if self.panes.showing_saved(self.panes.active) {
            1
        } else {
            self.panes.active
        };
        self.focus_pane(keep);
        self.panes.close(keep);
    }

    pub(super) fn compare_saved(&mut self) {
        let current = self.active_document();
        let snapshot = self.documents[current].buffer.saved_snapshot();
        self.start_comparison(current, current, Some(snapshot));
    }

    pub(super) fn compare_buffer(&mut self, old: usize) -> Result<(), String> {
        let current = self.active_document();
        if old == current {
            return Err("Select a different buffer to compare".into());
        }
        self.start_comparison(old, current, None);
        Ok(())
    }

    pub fn compare_startup_files(&mut self) -> Result<(), String> {
        if self.documents.len() != 2 {
            return Err("Diff requires two distinct files".into());
        }
        self.select_document(1);
        self.compare_buffer(0)
    }

    fn start_comparison(&mut self, old: usize, current: usize, saved: Option<Buffer>) {
        let split = self.panes.split.unwrap_or(Split::SideBySide);
        if self.panes.comparison.is_some() {
            self.leave_comparison();
        }
        let active = self.panes.active;
        self.set_split(split);
        if active == 0 {
            self.panes.entries.swap(0, 1);
        }
        self.panes.active = 1;
        self.panes.entries[0].document = old;
        self.panes.entries[1].document = current;
        self.panes.comparison = Some(Comparison::new(saved));
        self.refresh_saved_syntax();
    }

    pub fn prepare_comparison(&mut self, height: usize) {
        if self.panes.comparison.is_none() {
            return;
        }
        let active = self.panes.active;
        let head = self
            .search
            .as_ref()
            .and_then(search::Search::focus)
            .unwrap_or(self.buffer().selections()[0].head);
        let line = self.buffer().text().char_to_line(head);
        let margin = self.cursor_in().min(height.saturating_sub(1) / 2);
        if self
            .panes
            .comparison
            .as_ref()
            .is_some_and(|diff| diff.alignment.is_none())
        {
            let alignment = self.build_alignment();
            if let Some(diff) = &mut self.panes.comparison {
                diff.alignment = Some(alignment);
            }
        }
        let Some(diff) = &mut self.panes.comparison else {
            return;
        };
        let Some(alignment) = diff.alignment.as_ref() else {
            return;
        };
        diff.top = diff.top.min(alignment.len - 1);
        if diff.follow && height != 0 {
            let caret = alignment.row_for_line(line, active);
            diff.top = diff.top.min(caret.saturating_sub(margin));
            diff.top = diff.top.max((caret + margin + 1).saturating_sub(height));
        }
    }

    /// The alignment of the comparison, from the newest diff the worker has produced. Until
    /// the first one arrives, the rows line up one to one.
    fn build_alignment(&self) -> Alignment {
        let current = &self.documents[self.panes.entries[1].document];
        let lines = current.buffer.text().len_lines();
        let Some(comparison) = &self.panes.comparison else {
            return Alignment::unchanged(lines);
        };
        let (old, diff) = match &comparison.saved {
            Some(saved) if current.buffer.dirty() => (saved.text(), current.git.saved_diff()),
            Some(_) => return Alignment::unchanged(lines),
            None => (
                self.documents[self.panes.entries[0].document].buffer.text(),
                current.git.pair_diff(),
            ),
        };
        match diff {
            Some(diff) => Alignment::new(old, current.buffer.text(), diff),
            None => Alignment::unchanged(lines),
        }
    }

    pub(super) fn update_saved_comparison(&mut self, index: usize) {
        if self.panes.entries[1].document == index
            && let Some(diff) = &mut self.panes.comparison
            && diff.saved.is_some()
        {
            diff.saved = Some(self.documents[index].buffer.saved_snapshot());
            diff.saved_view = View::default();
            diff.alignment = None;
            self.refresh_saved_syntax();
        }
    }

    fn refresh_saved_syntax(&mut self) {
        let Some(comparison) = &mut self.panes.comparison else {
            return;
        };
        let Some(buffer) = comparison.saved.as_ref() else {
            return;
        };
        let rule = buffer
            .path
            .as_deref()
            .and_then(|path| self.config.languages.for_path(path));
        if let Err(error) = super::document::load_syntax(
            buffer,
            &mut comparison.saved_syntax,
            rule,
            &self.store,
            &self.config.languages,
            &self.config.theme,
        ) {
            self.error(format!("Saved version Tree-sitter: {error}"));
        }
    }

    pub(super) fn status_click(&mut self, item: StatusItem) {
        let command = match item {
            StatusItem::File | StatusItem::Path => Cmd::BufferSwitch,
            StatusItem::Pos => Cmd::NavGotoLine,
            StatusItem::IndentStyle => Cmd::EditShowIndentation,
            StatusItem::GotoPalette => Cmd::NavGotoPalette,
            StatusItem::Lsp => Cmd::LspStatus,
            StatusItem::Diagnostics => Cmd::LspDiagnostics,
            StatusItem::Format => Cmd::EditShowIndentation,
            StatusItem::Selections | StatusItem::Help => return,
        };
        self.run([command]);
    }
}
