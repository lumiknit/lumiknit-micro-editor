//! Command registry. Every command is one [`Def`] in a category table. This module joins
//! the tables and resolves names to compact command indexes.
//!
//! To add a command, add a `Def` to the matching category file. Its id must be unique,
//! `category:snake_case`, and the label is generated from the id unless `label` is set.
//! The category files are child modules of `app`, so a command can call private `App`
//! helpers directly.

use crate::{app::App, popup::input::InputAction};
use std::{borrow::Cow, collections::HashMap, sync::OnceLock};

pub(super) mod edit;
pub(super) mod file;
mod lsp;
mod nav;
mod search;
mod shell;
mod ui;

/// One command. Keymaps, the palette, and `lu --commands` all read this.
#[derive(Clone, Copy)]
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

/// An index into the static command table. Keymaps resolve names when compiled.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cmd(u16);

impl Cmd {
    fn def(self) -> &'static Def {
        &DEFS[usize::from(self.0)]
    }

    pub fn id(self) -> &'static str {
        self.def().id
    }

    pub fn clears_warnings(self) -> bool {
        static CLEARS_WARNINGS: [bool; COUNT] = {
            let mut flags = [false; COUNT];
            let mut i = 0;
            while i < COUNT {
                let name = DEFS[i].id.as_bytes();
                flags[i] = starts_with(name, b"nav:") || starts_with(name, b"edit:select");
                i += 1;
            }
            flags
        };
        CLEARS_WARNINGS[usize::from(self.0)]
    }

    pub fn label(self) -> Cow<'static, str> {
        self.def().label()
    }

    /// Description for the current selection state, such as `Copy selected ranges`.
    pub fn behavior(self, selected: bool) -> Cow<'static, str> {
        match self.def().behavior[usize::from(selected)] {
            Some(text) => Cow::Borrowed(text),
            None => self.label(),
        }
    }

    pub fn run(self, app: &mut App) -> Result<(), String> {
        (self.def().run)(app)
    }

    /// What the command does in a one-line input, if anything.
    pub fn input(self) -> Option<InputAction> {
        self.def().input
    }
}

const TABLES: [&[Def]; 8] = [
    file::COMMANDS,
    edit::COMMANDS,
    nav::COMMANDS,
    nav::MOTIONS,
    search::COMMANDS,
    shell::COMMANDS,
    ui::COMMANDS,
    lsp::COMMANDS,
];

const COUNT: usize = {
    let mut count = 0;
    let mut i = 0;
    while i < TABLES.len() {
        count += TABLES[i].len();
        i += 1;
    }
    assert!(count <= u16::MAX as usize + 1);
    count
};

static DEFS: [Def; COUNT] = {
    let mut defs = [PLAIN; COUNT];
    let mut offset = 0;
    let mut table = 0;
    while table < TABLES.len() {
        let mut i = 0;
        while i < TABLES[table].len() {
            defs[offset] = TABLES[table][i];
            offset += 1;
            i += 1;
        }
        table += 1;
    }
    defs
};

/// Every command, in table order.
pub fn all() -> &'static [Cmd] {
    static ALL: [Cmd; COUNT] = {
        let mut all = [Cmd(0); COUNT];
        let mut i = 0;
        while i < COUNT {
            all[i] = Cmd(i as u16);
            i += 1;
        }
        all
    };
    &ALL
}

/// Looks up a config or palette name by its exact id, such as `file:save`.
pub fn lookup(id: &str) -> Option<Cmd> {
    static BY_ID: OnceLock<HashMap<&'static str, Cmd>> = OnceLock::new();
    BY_ID
        .get_or_init(|| all().iter().map(|&cmd| (cmd.id(), cmd)).collect())
        .get(id)
        .copied()
}

/// Like [`lookup`], with the error text used for bad config entries.
pub fn find(id: &str) -> Result<Cmd, String> {
    lookup(id).ok_or_else(|| format!("Unknown command: {id}"))
}

/// Resolves an editor-owned command at compile time in a const context.
pub(crate) const fn builtin(id: &str) -> Cmd {
    let mut i = 0;
    while i < COUNT {
        let candidate = DEFS[i].id.as_bytes();
        if candidate.len() == id.len() && starts_with(candidate, id.as_bytes()) {
            return Cmd(i as u16);
        }
        i += 1;
    }
    panic!("unknown built-in command");
}

const fn starts_with(bytes: &[u8], prefix: &[u8]) -> bool {
    if bytes.len() < prefix.len() {
        return false;
    }
    let mut i = 0;
    while i < prefix.len() {
        if bytes[i] != prefix[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// `buffer:close` becomes `Buffer: Close`.
fn label_from_id(id: &str) -> String {
    let (category, name) = id.split_once(':').unwrap_or(("", id));
    let title = name
        .split('_')
        .map(capitalize)
        .collect::<Vec<_>>()
        .join(" ");
    format!("{}: {title}", capitalize(category))
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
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
        assert_eq!(
            builtin("edit:backspace").behavior(true),
            "Delete selected ranges"
        );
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
