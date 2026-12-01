//! List popups: a filtered list with one selected row. Enter and a click on the selected row
//! accept it. One list input and key code serves completion, the file explorer, the finder,
//! and every choice of actions.

use super::{Explorer, Finder, LineInput, Outcome, input::run_keys};
use crate::app::{App, Completion, commands::Cmd, files::FileKind};
use crate::theme::TextStyle;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::{
    cell::{OnceCell, RefCell},
    ops::Range,
    path::PathBuf,
    rc::Rc,
    time::SystemTime,
};

/// The styled runs of each source line of a preview: char ranges within the line.
pub type LineStyles = Vec<Vec<(Range<usize>, TextStyle)>>;

/// The action of one choice row. It runs with the whole app, so it can open other popups.
pub type Action = Box<dyn Fn(&mut App) -> Result<(), String>>;

/// What a row shows beside it, when the app can preview it.
pub enum Preview {
    Path(PathBuf),
    /// Text of an open buffer, by document index.
    Buffer(usize),
}

/// What the rows of a list were computed from. Rows are reused while the key is unchanged.
#[derive(Clone, PartialEq, Eq)]
pub struct RowsKey {
    pub query: String,
    pub hidden: bool,
    /// Sizes of the sources the rows are built from, such as the finder's targets.
    pub sources: [usize; 3],
}

/// What a preview was read from. The text is reused while the key is unchanged.
#[derive(Clone, PartialEq, Eq)]
pub enum PreviewKey {
    /// An open buffer, by document index and its version.
    Buffer { index: usize, version: usize },
    /// A file on disk, by path, modification time, and size.
    File {
        path: PathBuf,
        modified: Option<SystemTime>,
        len: u64,
    },
}

/// The text of a preview: the source lines from `first_line` (1-based) on. `requested` is the
/// line the text was read for, which is what it covers even when the file ends before it.
pub struct PreviewText {
    pub text: String,
    pub first_line: usize,
    /// Lines in `text`.
    pub lines: usize,
    pub requested: Option<usize>,
    /// Tree-sitter styles of the lines, computed once when the text is first shown. Empty
    /// when the text is not highlighted. The text owns them, so closing the popup drops them.
    pub styles: OnceCell<LineStyles>,
}

impl PreviewText {
    /// A text of `text` that starts at source line `first_line`, read for `requested`.
    pub fn new(text: String, first_line: usize, requested: Option<usize>) -> Self {
        Self {
            lines: text.lines().count(),
            text,
            first_line,
            requested,
            styles: OnceCell::new(),
        }
    }

    /// Whether this text is the one to show for a preview of `line`, or the top when `None`.
    pub fn covers(&self, line: Option<usize>) -> bool {
        match line {
            _ if self.requested == line => true,
            Some(line) => self.contains(line),
            None => self.first_line == 1,
        }
    }

    /// Whether source line `line` is in the text.
    pub fn contains(&self, line: usize) -> bool {
        self.first_line <= line && line < self.first_line + self.lines
    }
}

pub struct List {
    pub title: String,
    pub body: Body,
    /// The query. Filters the rows, or names the path in the explorer.
    pub input: LineInput,
    /// Index into the rows as drawn last. Clamped by the rows on each key.
    pub selected: usize,
    /// Drawn in the top-right corner, at the width of a buffer name list.
    pub corner: bool,
    /// The rows last built, with what they were built from.
    rows_cache: RefCell<Option<(RowsKey, Rc<[Row]>)>>,
    /// The preview text last loaded, with what it was loaded from.
    preview_cache: RefCell<Option<(PreviewKey, Option<Rc<PreviewText>>)>>,
    /// Lowercased match text of each `Fixed` item, built once, since the items do not change
    /// once the list is open. Empty for other bodies.
    haystacks: Vec<String>,
}

pub enum Body {
    /// Items chosen when the popup opened. The query filters them.
    Fixed(Vec<Item>),
    /// Completion candidates. The app supplies the candidates and the docs pane.
    Completion(Completion),
    Explorer(Explorer),
    /// The go-to finder. The app computes its rows, since they depend on the open buffers
    /// and on the search.
    Finder(Finder),
}

/// One choice: a label, a detail in the right column, and what picking it does.
pub struct Item {
    pub label: String,
    pub detail: Option<String>,
    /// Set for file entries, so the list can color them.
    pub kind: Option<FileKind>,
    pub preview: Option<Preview>,
    pub action: Action,
}

/// One row as drawn. `index` is the row's item in its body, which is what `Accept` names.
#[derive(Clone)]
pub struct Row {
    pub index: usize,
    pub text: String,
    /// Shown in the right column. The filter matches it too.
    pub shortcut: Option<String>,
    pub path: Option<PathBuf>,
    pub kind: Option<FileKind>,
    /// Bytes at the start of `text` that name the location, such as `path:line:` of a grep
    /// hit. They are drawn with the `ui.popup.location` style. Zero means none.
    pub location: usize,
}

impl Row {
    /// A row for an item or candidate, which has no path.
    fn new(index: usize, text: String, shortcut: Option<String>, kind: Option<FileKind>) -> Self {
        Self {
            index,
            text,
            shortcut,
            path: None,
            kind,
            location: 0,
        }
    }
}

impl List {
    pub fn new(title: impl Into<String>, body: Body) -> Self {
        let haystacks = match &body {
            Body::Fixed(items) => items
                .iter()
                .map(|item| match &item.detail {
                    Some(detail) => format!("{}  {detail}", item.label),
                    None => item.label.clone(),
                })
                .map(|text| text.to_lowercase())
                .collect(),
            _ => Vec::new(),
        };
        Self {
            title: title.into(),
            body,
            input: LineInput::default(),
            selected: 0,
            corner: false,
            rows_cache: RefCell::new(None),
            preview_cache: RefCell::new(None),
            haystacks,
        }
    }

    /// Draws the list in the top-right corner.
    pub fn in_corner(mut self) -> Self {
        self.corner = true;
        self
    }

    /// Whether the rows are files, so the list is laid out as a finder.
    pub fn is_finder(&self) -> bool {
        match &self.body {
            Body::Explorer(_) => true,
            Body::Finder(finder) => finder.is_finder(self.input.text()),
            _ => false,
        }
    }

    /// The rows the popup can list by itself. A finder has none here: the app supplies them.
    /// `hidden` says whether hidden files are listed.
    pub fn rows(&self, hidden: bool) -> Rc<[Row]> {
        match &self.body {
            Body::Fixed(items) => {
                let key = RowsKey {
                    query: self.input.text().to_owned(),
                    hidden: false,
                    sources: [0; 3],
                };
                self.cached_rows(key, || {
                    let query: Vec<char> = self.input.text().to_lowercase().chars().collect();
                    rank(
                        items.iter().zip(&self.haystacks).enumerate(),
                        |(_, (_, haystack))| fuzzy_score_lowercased(haystack, &query),
                    )
                    .into_iter()
                    .map(|(index, (item, _))| {
                        Row::new(index, item.label.clone(), item.detail.clone(), item.kind)
                    })
                    .collect()
                })
            }
            // The query does not filter completion candidates, so these rows are not cached.
            Body::Completion(completion) => completion
                .candidates
                .iter()
                .enumerate()
                .map(|(index, item)| Row::new(index, item.label.clone(), None, None))
                .collect(),
            Body::Explorer(explorer) => Rc::from(explorer.rows(self.input.text(), hidden)),
            Body::Finder(_) => Rc::from(Vec::new()),
        }
    }

    /// The rows for `key`, built by `build` unless the cache holds them already.
    pub fn cached_rows(&self, key: RowsKey, build: impl FnOnce() -> Vec<Row>) -> Rc<[Row]> {
        if let Some((cached, rows)) = self.rows_cache.borrow().as_ref()
            && *cached == key
        {
            return Rc::clone(rows);
        }
        let rows: Rc<[Row]> = Rc::from(build());
        *self.rows_cache.borrow_mut() = Some((key, Rc::clone(&rows)));
        rows
    }

    /// The preview text for `key` around `line`, loaded by `load` unless the cache holds a text
    /// that covers `line`.
    pub fn cached_preview(
        &self,
        key: PreviewKey,
        line: Option<usize>,
        load: impl FnOnce() -> Option<PreviewText>,
    ) -> Option<Rc<PreviewText>> {
        if let Some((cached, text)) = self.preview_cache.borrow().as_ref()
            && *cached == key
            && text.as_ref().is_none_or(|text| text.covers(line))
        {
            return text.clone();
        }
        let text: Option<Rc<PreviewText>> = load().map(Rc::new);
        *self.preview_cache.borrow_mut() = Some((key, text.clone()));
        text
    }

    /// Handles a key. `bound` are the commands the keymap binds to it. `rows` are the rows as
    /// the app last drew them.
    pub fn key(&mut self, event: KeyEvent, bound: Option<&[Cmd]>, rows: &[Row]) -> Outcome {
        match event.code {
            KeyCode::Char('.') if event.modifiers == KeyModifiers::CONTROL && self.is_finder() => {
                return Outcome::ToggleHidden;
            }
            KeyCode::F(5) if matches!(self.body, Body::Explorer(_)) => {
                if let Body::Explorer(explorer) = &self.body {
                    explorer.refresh();
                }
            }
            KeyCode::Enter => return self.enter(rows),
            _ => {}
        }
        let previous = self.input.text().to_owned();
        let keyed = run_keys(&mut self.input, bound, &event);
        if keyed.rows != 0 {
            self.scroll(keyed.rows < 0, keyed.rows.unsigned_abs(), rows.len());
        }
        if keyed.changed {
            return Outcome::Edited {
                previous,
                copied: keyed.copied,
            };
        }
        if let Some(text) = keyed.copied {
            return Outcome::Copy(text);
        }
        if keyed.paste {
            return Outcome::Paste;
        }
        Outcome::None
    }

    /// A click on row `index`. A row that is not selected (or completion that is not
    /// armed) only gets selected. Clicking the selected row accepts it, like Enter.
    pub fn click(&mut self, index: usize, rows: &[Row]) -> Outcome {
        let armed = match &self.body {
            Body::Completion(completion) => completion.armed,
            _ => true,
        };
        if self.selected != index || !armed {
            self.selected = index;
            if let Body::Completion(completion) = &mut self.body {
                completion.armed = true;
            }
            return Outcome::None;
        }
        self.enter(rows)
    }

    /// Moves the selection by `steps` rows, within `len` rows.
    pub fn scroll(&mut self, up: bool, steps: usize, len: usize) {
        if steps == 0 {
            return;
        }
        let last = len.saturating_sub(1);
        self.selected = if up {
            self.selected.saturating_sub(steps)
        } else {
            self.selected.saturating_add(steps).min(last)
        };
    }

    /// Enter on the selected row. In the explorer a folder is entered here. Anything else
    /// is accepted for the app to act on.
    fn enter(&mut self, rows: &[Row]) -> Outcome {
        let row = rows.get(self.selected);
        if let Body::Explorer(explorer) = &mut self.body
            && let Some(path) = row.and_then(|row| row.path.as_deref())
            && path.is_dir()
        {
            return match crate::app::resolve_path(path) {
                Ok(path) => {
                    explorer.enter(path);
                    self.input.set_text("");
                    self.selected = 0;
                    Outcome::None
                }
                Err(error) => Outcome::Error(error),
            };
        }
        Outcome::Accept(row.map(|row| row.index))
    }
}

/// Keeps the candidates that `key` scores, best first. A candidate scores `None` when it does
/// not match. Candidates with equal scores keep their order.
pub fn rank<T, K: Ord>(
    candidates: impl IntoIterator<Item = T>,
    key: impl Fn(&T) -> Option<K>,
) -> Vec<T> {
    let mut ranked: Vec<(K, T)> = candidates
        .into_iter()
        .filter_map(|item| Some((key(&item)?, item)))
        .collect();
    ranked.sort_by(|(a, _), (b, _)| a.cmp(b));
    ranked.into_iter().map(|(_, item)| item).collect()
}

/// Fuzzy match of `query` (lowercase characters) against `label`. Lower is better. `None`
/// when the characters do not appear in order.
pub fn fuzzy_score(label: &str, query: &[char]) -> Option<usize> {
    fuzzy_score_lowercased(&label.to_lowercase(), query)
}

/// `fuzzy_score` for a `label` that is already lowercase, so each item is lowercased once.
pub fn fuzzy_score_lowercased(label: &str, query: &[char]) -> Option<usize> {
    if query.is_empty() {
        return Some(0);
    }
    let mut remaining = query.iter();
    let mut target = remaining.next()?;
    let mut start = None;
    for (position, ch) in label.chars().enumerate() {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_match_needs_the_characters_in_order() {
        let query: Vec<char> = "ab".chars().collect();
        assert_eq!(fuzzy_score("ab", &query), Some(2));
        assert_eq!(fuzzy_score("ba", &query), None);
        assert_eq!(fuzzy_score("xyz", &query), None);
        assert_eq!(fuzzy_score("anything", &[]), Some(0));
    }

    #[test]
    fn rank_drops_non_matches_and_keeps_ties_in_input_order() {
        let ranked = rank(["bb", "a", "cc", "dd", "e"], |s| {
            (*s != "dd").then_some(s.len())
        });
        assert_eq!(ranked, ["a", "e", "bb", "cc"]);
    }
}
