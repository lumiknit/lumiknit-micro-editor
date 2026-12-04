//! Command registry. Every built-in command is a variant of [`Cmd`] with its [`Def`], all
//! declared in `table.rs`. Keymaps and the palette name commands by id at runtime, so this
//! module also resolves those strings.
//!
//! To add a command, add a variant and its `Def` to `table.rs`. The id must be unique,
//! `category:snake_case`, and the label is generated from the id unless `label` is set.
//! The category files are child modules of `app`, so a command can call private `App`
//! helpers directly.

use crate::{app::App, popup::input::InputAction};
use std::{borrow::Cow, collections::HashMap, sync::OnceLock};

pub(super) mod edit;
pub(super) mod file;
mod lsp;
mod nav;
mod table;

pub use table::Cmd;
use table::DEFS;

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

impl Cmd {
    fn def(self) -> &'static Def {
        &DEFS[self as usize]
    }

    pub fn id(self) -> &'static str {
        self.def().id
    }

    pub fn clears_warnings(self) -> bool {
        let id = self.id();
        id.starts_with("nav:") || id.starts_with("edit:select")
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

/// Every command, in table order.
pub fn all() -> &'static [Cmd] {
    Cmd::ALL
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
mod tests;
