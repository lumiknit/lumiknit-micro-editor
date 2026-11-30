use super::{
    App, Body, List, Popup,
    commands::{Cmd, builtin},
    lsp,
};
use crate::textutil::{is_word_char, word_range};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionTextEdit, Documentation, InsertTextFormat,
};
use ropey::Rope;
use std::{collections::HashSet, ops::Range};

type Edit = (Range<usize>, String);

pub struct Candidate {
    pub label: String,
    pub kind: &'static str,
    pub documentation: Option<String>,
    primary: Edit,
    additional: Vec<Edit>,
}

pub struct Completion {
    pub candidates: Vec<Candidate>,
    pub armed: bool,
    pub pending: bool,
    offset: usize,
    version: usize,
    /// The candidate whose text is in the buffer while the selection previews it.
    preview: Option<Preview>,
    /// Buffer revision before the first preview, restored when the preview is put back.
    revision: usize,
}

/// Text that a selected candidate put in the buffer. The text before it is kept, so the
/// preview can be put back exactly.
struct Preview {
    index: usize,
    start: usize,
    original: String,
    inserted: usize,
}

impl App {
    pub fn completing(&self) -> bool {
        matches!(
            self.popup,
            Some(Popup::List(List {
                body: Body::Completion(_),
                ..
            }))
        )
    }

    /// Whether the open completion list has a candidate selected and previewed in the buffer.
    pub(super) fn candidate_previewed(&self) -> bool {
        matches!(
            &self.popup,
            Some(Popup::List(List { body: Body::Completion(completion), .. }))
                if completion.preview.is_some()
        )
    }

    pub(super) fn show_completion(&mut self, typed: Option<char>) {
        if !self.config.settings.autocomplete.enabled || self.pane_read_only(self.active_pane()) {
            return;
        }
        let buffer = self.buffer();
        let [selection] = buffer.selections() else {
            return;
        };
        if !selection.range().is_empty() || self.showing_saved(self.active_pane()) {
            return;
        }
        let offset = selection.head;
        let version = buffer.version();
        let text = buffer.text();
        let range = word_range(text, offset);
        let prefix = text.slice(range.start..offset).to_string();
        let manual = typed.is_none();
        let word = prefix.chars().count() >= 2 && typed.is_some_and(is_word_char);
        let candidates = if !prefix.is_empty() && (manual || word) {
            words(text, range, &prefix)
        } else {
            Vec::new()
        };
        let pending = buffer.path.clone().is_some_and(|path| {
            let text = self.buffer().text().clone();
            self.lsp.completion(&path, offset, &text, typed, word)
        });
        if pending || !candidates.is_empty() {
            self.menu(List::new(
                "Completions",
                Body::Completion(Completion {
                    armed: manual,
                    candidates,
                    pending,
                    offset,
                    version,
                    preview: None,
                    revision: 0,
                }),
            ));
        } else if manual {
            self.info("No completions");
        }
    }

    pub(super) fn receive_completion(
        &mut self,
        origin: lsp::Origin,
        positions: lsp::Positions,
        items: Vec<CompletionItem>,
    ) {
        let buffer = self.buffer();
        let Some(Popup::List(List {
            body: Body::Completion(list),
            ..
        })) = self.popup.as_ref()
        else {
            return;
        };
        if !list.pending
            || origin.offset != list.offset
            || buffer.path.as_ref() != Some(&origin.path)
            || buffer.version() != list.version
        {
            return;
        }
        let text = buffer.text();
        let range = word_range(text, list.offset);
        let mut candidates: Vec<_> = items
            .into_iter()
            .filter_map(|item| server_candidate(text, positions, list.offset, &range, item))
            .take(100)
            .collect();
        let Some(Popup::List(List {
            body: Body::Completion(list),
            ..
        })) = self.popup.as_mut()
        else {
            return;
        };
        list.pending = false;
        if list.armed && !list.candidates.is_empty() {
            list.candidates.append(&mut candidates);
        } else {
            let labels: HashSet<_> = candidates.iter().map(|item| item.label.as_str()).collect();
            list.candidates
                .retain(|item| !labels.contains(item.label.as_str()));
            candidates.append(&mut list.candidates);
            list.candidates = candidates;
        }
        if list.candidates.is_empty() {
            if list.armed {
                self.info("No completions");
            }
            self.popup = None;
        }
    }

    /// Keys that act on an open completion list. Returns false when the keys should run
    /// as ordinary commands.
    pub(super) fn completion_command(&mut self, commands: &[Cmd]) -> bool {
        const UP: Cmd = builtin("nav:up");
        const DOWN: Cmd = builtin("nav:down");
        const TAB: Cmd = builtin("edit:tab");
        const UNINDENT: Cmd = builtin("edit:unindent_lines");
        const NEWLINE: Cmd = builtin("edit:newline");
        const ACCEPT: Cmd = builtin("edit:complete_or_accept");
        match commands {
            [UP | UNINDENT] => self.select_completion(true, 1),
            [DOWN | TAB] => self.select_completion(false, 1),
            [NEWLINE] => self.finish_completion(false),
            [ACCEPT] if self.completing() => self.finish_completion(false),
            _ => false,
        }
    }

    pub(super) fn select_completion(&mut self, up: bool, steps: usize) -> bool {
        let Some(Popup::List(List {
            body: Body::Completion(list),
            selected,
            ..
        })) = self.popup.as_mut()
        else {
            return false;
        };
        if list.candidates.is_empty() {
            return false;
        }
        let len = list.candidates.len();
        let last = len - 1;
        // Moving past either end wraps around.
        *selected = match (list.armed, up) {
            (true, true) => (*selected + len - steps % len) % len,
            (true, false) => (*selected + steps) % len,
            (false, true) => last,
            (false, false) => 0,
        };
        list.armed = true;
        self.preview_completion();
        true
    }

    /// Shows the selected candidate in the buffer. Pending lists wait for the server first,
    /// since its answer would not match a changed buffer.
    pub(super) fn preview_completion(&mut self) {
        let Some(mut list) = self.take_completion() else {
            return;
        };
        if let Body::Completion(completion) = &mut list.body {
            self.preview_candidate(completion, list.selected);
        }
        self.popup = Some(Popup::List(list));
    }

    fn preview_candidate(&mut self, completion: &mut Completion, selected: usize) {
        if completion.pending
            || completion
                .preview
                .as_ref()
                .is_some_and(|preview| preview.index == selected)
            || self.pane_read_only(self.active_pane())
        {
            return;
        }
        let Some(item) = completion.candidates.get(selected) else {
            return;
        };
        let (range, text) = item.primary.clone();
        let buffer = self.buffer();
        if completion.version != buffer.version() || range.end > buffer.text().len_chars() {
            return;
        }
        if completion.preview.is_none() {
            completion.revision = buffer.revision();
        }
        self.restore_preview(completion);
        let text = self.buffer().normalize_newlines(&text);
        let original = self.buffer().text().slice(range.clone()).to_string();
        let inserted = text.chars().count();
        let cursor = range.start + inserted;
        self.edit_buffer(|buffer, _| buffer.preview_replace(range.clone(), &text, cursor));
        completion.preview = Some(Preview {
            index: selected,
            start: range.start,
            original,
            inserted,
        });
        completion.version = self.buffer().version();
    }

    /// Puts back the text that a preview replaced, along with the revision from before it.
    fn restore_preview(&mut self, completion: &mut Completion) {
        let Some(preview) = completion.preview.take() else {
            return;
        };
        let offset = completion.offset;
        let range = preview.start..preview.start + preview.inserted;
        self.edit_buffer(|buffer, _| buffer.preview_replace(range, &preview.original, offset));
        self.buffer_mut().set_revision(completion.revision);
        completion.version = self.buffer().version();
    }

    /// Makes candidate `index` the buffer text. A preview is put back first, so the result
    /// is one edit on the original text. That edit is one undo step. `additional` also
    /// applies the candidate's additional edits.
    fn accept_candidate(&mut self, completion: &mut Completion, index: usize, additional: bool) {
        if completion.version != self.buffer().version() {
            return;
        }
        self.restore_preview(completion);
        if self.buffer().selections() != [super::Selection::cursor(completion.offset)] {
            return;
        }
        if let Some(item) = completion.candidates.get(index) {
            let primary = item.primary.clone();
            let additional = if additional {
                item.additional.clone()
            } else {
                Vec::new()
            };
            let limit = self.config.settings.editor.undo_limit;
            self.edit_buffer(|buffer, _| buffer.complete(primary, additional, limit));
        }
    }

    /// Takes the open completion list out of the popup, so the app and the list can change
    /// separately. The caller puts it back.
    fn take_completion(&mut self) -> Option<List> {
        if !self.completing() {
            return None;
        }
        match self.popup.take() {
            Some(Popup::List(list)) => Some(list),
            other => {
                self.popup = other;
                None
            }
        }
    }

    pub(super) fn finish_completion(&mut self, accept_unselected: bool) -> bool {
        if matches!(&self.popup, Some(Popup::List(List { body: Body::Completion(list), .. }))
            if !list.candidates.is_empty() && (list.armed || accept_unselected))
        {
            self.popup_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            return true;
        }
        self.dismiss_completion();
        false
    }

    /// Closes the list. A previewed candidate stays in the buffer, as if it was accepted
    /// without its additional edits.
    pub(super) fn dismiss_completion(&mut self) {
        if let Some(mut list) = self.take_completion() {
            if let Body::Completion(completion) = &mut list.body
                && let Some(index) = completion.preview.as_ref().map(|preview| preview.index)
            {
                self.accept_candidate(completion, index, false);
            }
            self.commands.clear();
        }
    }

    /// Esc. Closes the list and puts back the text that a preview replaced.
    pub(super) fn cancel_completion(&mut self) {
        if let Some(mut list) = self.take_completion() {
            if let Body::Completion(completion) = &mut list.body {
                self.restore_preview(completion);
            }
            self.commands.clear();
        }
    }

    /// Stops waiting for a server response that will never arrive. Word candidates
    /// stay visible; the popup closes when there is nothing left to show.
    pub(super) fn abandon_pending_completion(&mut self) {
        let Some(Popup::List(List {
            body: Body::Completion(list),
            ..
        })) = self.popup.as_mut()
        else {
            return;
        };
        if !list.pending {
            return;
        }
        list.pending = false;
        if list.candidates.is_empty() {
            self.popup = None;
        }
    }

    /// Enter on a candidate. Applies it with its additional edits.
    pub(super) fn apply_completion(&mut self, list: &mut Completion, selected: usize) {
        self.accept_candidate(list, selected, true);
    }
}

fn words(text: &Rope, range: Range<usize>, prefix: &str) -> Vec<Candidate> {
    let current = text.slice(range.clone()).to_string();
    // Prefer words near the cursor and bound work during typing in large files.
    let start = range.start.saturating_sub(32_768);
    let end = range.end.saturating_add(32_768).min(text.len_chars());
    let nearby = text
        .slice(word_range(text, start).start..word_range(text, end).end)
        .to_string();
    let mut seen = HashSet::new();
    nearby
        .split(|ch| !is_word_char(ch))
        .filter(|word| word.starts_with(prefix) && *word != current && seen.insert(*word))
        .take(50)
        .map(|word| Candidate {
            label: word.to_owned(),
            kind: "",
            documentation: None,
            primary: (range.clone(), word.to_owned()),
            additional: Vec::new(),
        })
        .collect()
}

fn server_candidate(
    text: &Rope,
    positions: lsp::Positions,
    offset: usize,
    fallback: &Range<usize>,
    item: CompletionItem,
) -> Option<Candidate> {
    if item.insert_text_format == Some(InsertTextFormat::SNIPPET) {
        return None;
    }
    let range = |range: lsp_types::Range| {
        let start = positions.offset(text, range.start)?;
        let end = positions.offset(text, range.end)?;
        (start <= end
            && positions.position(text, start) == range.start
            && positions.position(text, end) == range.end)
            .then_some(start..end)
    };
    let primary = match item.text_edit {
        Some(CompletionTextEdit::Edit(edit)) => (range(edit.range)?, edit.new_text),
        Some(CompletionTextEdit::InsertAndReplace(edit)) => (range(edit.replace)?, edit.new_text),
        None => (
            fallback.clone(),
            item.insert_text.unwrap_or_else(|| item.label.clone()),
        ),
    };
    if !(primary.0.start <= offset && offset <= primary.0.end) {
        return None;
    }
    let additional = item
        .additional_text_edits
        .unwrap_or_default()
        .into_iter()
        .map(|edit| Some((range(edit.range)?, edit.new_text)))
        .collect::<Option<Vec<_>>>()?;
    let mut ranges: Vec<_> = std::iter::once(&primary.0)
        .chain(additional.iter().map(|(range, _)| range))
        .collect();
    ranges.sort_by_key(|range| (range.start, range.end));
    if ranges
        .windows(2)
        .any(|pair| pair[0].end > pair[1].start || pair[0].start == pair[1].start)
    {
        return None;
    }
    Some(Candidate {
        label: item.label,
        kind: match item.kind {
            Some(CompletionItemKind::MODULE) => "M",
            Some(CompletionItemKind::INTERFACE) => "I",
            Some(CompletionItemKind::FUNCTION) => "F",
            Some(CompletionItemKind::METHOD) => "m",
            Some(
                CompletionItemKind::CLASS
                | CompletionItemKind::STRUCT
                | CompletionItemKind::TYPE_PARAMETER,
            ) => "T",
            Some(
                CompletionItemKind::FIELD
                | CompletionItemKind::PROPERTY
                | CompletionItemKind::VARIABLE,
            ) => "V",
            Some(CompletionItemKind::CONSTANT | CompletionItemKind::ENUM_MEMBER) => "C",
            Some(CompletionItemKind::KEYWORD) => "K",
            _ => "",
        },
        documentation: item
            .documentation
            .map(|doc| match doc {
                Documentation::String(text) => text,
                Documentation::MarkupContent(text) => text.value,
            })
            .filter(|text| !text.trim().is_empty())
            .or(item.detail),
        primary,
        additional,
    })
}

#[cfg(test)]
mod tests {
    use crate::app::{App, Body, List, Popup};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn press(app: &mut App, code: KeyCode) {
        app.key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn selected(app: &App) -> Option<usize> {
        match &app.popup {
            Some(Popup::List(List {
                body: Body::Completion(_),
                selected,
                ..
            })) => Some(*selected),
            _ => None,
        }
    }

    /// An app with `alp` typed at the end of the last line, and the list open on it. The
    /// candidates are `alpha` and `alpine`.
    fn typed_prefix() -> App {
        let mut app = App::for_tests(vec![]);
        app.paste("alpha\nalpine\nal\n");
        app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::CONTROL));
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalp\n");
        assert!(app.completing());
        app
    }

    #[test]
    fn tab_and_shift_tab_cycle_and_preview_the_candidate() {
        let mut app = typed_prefix();

        press(&mut app, KeyCode::Tab);
        assert_eq!(selected(&app), Some(0));
        assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpha\n");

        press(&mut app, KeyCode::Tab);
        assert_eq!(selected(&app), Some(1));
        assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpine\n");

        // Tab past the last candidate wraps to the first.
        press(&mut app, KeyCode::Tab);
        assert_eq!(selected(&app), Some(0));

        // Shift+Tab from the first candidate wraps to the last.
        app.key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        assert_eq!(selected(&app), Some(1));
        assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpine\n");

        // Esc accepts the previewed candidate, as Enter does.
        app.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpine\n");
    }

    #[test]
    fn esc_without_a_selected_candidate_closes_the_list_and_keeps_the_text() {
        let mut app = typed_prefix();
        let before = app.buffer().text().to_string();
        press(&mut app, KeyCode::Esc);
        assert!(app.popup.is_none());
        assert_eq!(app.buffer().text().to_string(), before);
        // Nothing was previewed, so the cursor stays at the end of the typed prefix.
        let cursor = "alpha\nalpine\nalp".chars().count();
        assert!(app.buffer().selections() == [crate::app::Selection::cursor(cursor)]);
    }

    #[test]
    fn esc_accepts_the_previewed_candidate_like_enter() {
        let mut app = typed_prefix();
        let before = app.buffer().text().to_string();
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Tab);
        assert_ne!(app.buffer().text().to_string(), before);

        press(&mut app, KeyCode::Esc);
        assert!(app.popup.is_none());
        assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpine\n");

        // Accepting is one undo step, the same as Enter.
        app.key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
        assert_eq!(app.buffer().text().to_string(), before);
    }

    #[test]
    fn enter_accepts_the_preview_as_one_undo_step() {
        let mut app = typed_prefix();
        let before = app.buffer().text().to_string();
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Tab);

        press(&mut app, KeyCode::Enter);
        assert!(app.popup.is_none());
        assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpine\n");

        // One undo returns to the text from before the list opened.
        app.key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL));
        assert_eq!(app.buffer().text().to_string(), before);
    }

    #[test]
    fn typing_keeps_the_previewed_text_and_goes_on() {
        let mut app = typed_prefix();
        press(&mut app, KeyCode::Tab);
        press(&mut app, KeyCode::Char('x'));
        assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalphax\n");
    }
}
