//! Command registry. Every command is one [`Def`] in a category table. This module joins
//! the tables, indexes them by id, and is the only place that knows the list.
//!
//! To add a command, add a `Def` to the matching category file. Its id must be unique,
//! `category:snake_case`, and the label is generated from the id unless `label` is set.
//! The category files are child modules of `app`, so a command can call private `App`
//! helpers directly.

use crate::{app::App, popup::input::InputAction};
use std::{
    borrow::Cow,
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::OnceLock,
};

pub(super) mod edit;
pub(super) mod file;
mod lsp;
mod nav;
mod search;
mod shell;
mod ui;

/// One command. Keymaps, the palette, and `lu --commands` all read this.
pub struct Def {
    /// `category:snake_case`, such as `file:save`. Config files use this id.
    pub id: &'static str,
    /// Display text. `None` generates it from the id: `buffer:close` is `Buffer: Close`.
    pub label: Option<&'static str>,
    pub run: fn(&mut App) -> Result<(), String>,
    /// Description when there is no selection (index 0) and when there is one (index 1).
    /// `None` shows the label instead.
    pub behavior: [Option<&'static str>; 2],
    /// What the command does inside a one-line input (search bar, list query, prompt).
    /// `None` means the input ignores it, so only vertical movement, Enter, and Esc reach
    /// the list or the item.
    pub input: Option<InputAction>,
}

/// Base for struct update syntax: `Def { id: "x:y", run: |app| ..., ..PLAIN }`.
pub(super) const PLAIN: Def = Def {
    id: "",
    label: None,
    run: |_| Ok(()),
    behavior: [None, None],
    input: None,
};

impl Def {
    pub fn label(&self) -> Cow<'static, str> {
        match self.label {
            Some(label) => Cow::Borrowed(label),
            None => Cow::Owned(label_from_id(self.id)),
        }
    }
}

/// A registered command. Two `Cmd`s are equal when their ids are equal.
#[derive(Clone, Copy)]
pub struct Cmd(pub &'static Def);

impl Cmd {
    pub fn id(self) -> &'static str {
        self.0.id
    }

    pub fn label(self) -> Cow<'static, str> {
        self.0.label()
    }

    /// Description for the current selection state, such as `Copy selected ranges`.
    pub fn behavior(self, selected: bool) -> Cow<'static, str> {
        match self.0.behavior[usize::from(selected)] {
            Some(text) => Cow::Borrowed(text),
            None => self.label(),
        }
    }

    pub fn run(self, app: &mut App) -> Result<(), String> {
        (self.0.run)(app)
    }

    /// What the command does in a one-line input, if anything.
    pub fn input(self) -> Option<InputAction> {
        self.0.input
    }
}

impl PartialEq for Cmd {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }
}

impl Eq for Cmd {}

impl Hash for Cmd {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.id.hash(state);
    }
}

struct Registry {
    all: Vec<Cmd>,
    by_id: HashMap<&'static str, Cmd>,
}

static REGISTRY: OnceLock<Registry> = OnceLock::new();

fn registry() -> &'static Registry {
    REGISTRY.get_or_init(|| {
        let tables: [&'static [Def]; 8] = [
            file::COMMANDS,
            edit::COMMANDS,
            nav::COMMANDS,
            nav::MOTIONS,
            search::COMMANDS,
            shell::COMMANDS,
            ui::COMMANDS,
            lsp::COMMANDS,
        ];
        let all: Vec<Cmd> = tables
            .into_iter()
            .flat_map(|table| table.iter())
            .map(Cmd)
            .collect();
        let by_id = all.iter().map(|cmd| (cmd.id(), *cmd)).collect();
        Registry { all, by_id }
    })
}

/// Every command, in table order.
pub fn all() -> &'static [Cmd] {
    &registry().all
}

/// Looks up a command by its exact id, such as `file:save`.
pub fn lookup(id: &str) -> Option<Cmd> {
    registry().by_id.get(id).copied()
}

/// Like [`lookup`], with the error text used for bad config entries.
pub fn find(id: &str) -> Result<Cmd, String> {
    lookup(id).ok_or_else(|| format!("Unknown command: {id}"))
}

/// Looks up an id the editor itself uses. Panics if it is missing, which the registry
/// tests rule out.
pub(crate) fn builtin(id: &str) -> Cmd {
    lookup(id).unwrap_or_else(|| panic!("built-in command missing: {id}"))
}

/// `buffer:close` becomes `Buffer: Close`.
fn label_from_id(id: &str) -> String {
    let (category, name) = id.split_once(':').unwrap_or(("", id));
    let title = name.split('_').map(capitalize).collect::<Vec<_>>().join(" ");
    format!("{}: {title}", capitalize(category))
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_are_unique_snake_case() {
        let is_snake = |part: &str| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        };
        let mut seen = HashSet::new();
        for cmd in all() {
            let id = cmd.id();
            assert!(seen.insert(id), "duplicate id {id}");
            let (category, name) = id
                .split_once(':')
                .unwrap_or_else(|| panic!("id without category: {id}"));
            assert!(is_snake(category) && is_snake(name), "not snake_case: {id}");
        }
    }

    #[test]
    fn find_takes_exact_ids_only() {
        assert_eq!(find("buffer:close").unwrap().id(), "buffer:close");
        assert!(find("close").is_err());
        assert!(find("buffer:close_buffer").is_err());
        assert!(find("buffer:close-buffer").is_err());
        assert!(find("file:reload-file").is_err());
        assert!(find("reload-file").is_err());
    }

    #[test]
    fn labels_come_from_ids_unless_overridden() {
        let label = |id| builtin(id).label().into_owned();
        assert_eq!(label("buffer:close"), "Buffer: Close");
        assert_eq!(label("pane:split_stacked"), "Pane: Split Stacked");
        assert_eq!(label("app:palette"), "Command Palette");
        assert_eq!(label("edit:select_line_start"), "Edit: Select Line Start");
    }

    #[test]
    fn behavior_depends_on_selection_and_falls_back_to_label() {
        assert_eq!(builtin("edit:copy").behavior(false), "Copy cursor lines");
        assert_eq!(builtin("edit:copy").behavior(true), "Copy selected ranges");
        assert_eq!(builtin("edit:backspace").behavior(false), "Edit: Backspace");
        assert_eq!(builtin("edit:backspace").behavior(true), "Delete selected ranges");
    }

    #[test]
    fn commands_compare_by_id() {
        assert!(builtin("file:save") == find("file:save").unwrap());
        assert!(builtin("file:save") != builtin("file:save_as"));
    }

    #[test]
    fn internal_ids_exist() {
        // Every id the editor refers to internally must exist.
        for id in [
            "app:palette",
            "nav:goto_palette",
            "nav:live_grep",
            "nav:goto_line",
            "file:save_all_quit",
            "edit:complete_or_accept",
            "view:toggle_notifications",
            "shell:pipe",
            "ts:smart_expand",
        ] {
            assert!(lookup(id).is_some(), "missing {id}");
        }
    }
}
