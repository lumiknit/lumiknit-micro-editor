//! Buffer search and replace.

use super::{Def, PLAIN, builtin};

pub const COMMANDS: &[Def] = &[
    Def {
        id: "search:regex",
        run: |app| {
            let mut search = crate::search::Search::new(app.buffer());
            // The search bar's hint names the key that marks matches, as the keymap has it.
            if let Some(key) = app.shortcut(const { builtin("edit:select_next_occurrence") }, false)
            {
                search.mark_key = key.to_owned();
            }
            app.search = Some(search);
            Ok(())
        },
        behavior: [
            Some("Search the buffer with a regex"),
            Some("Search the selected ranges with a regex"),
        ],
        ..PLAIN
    },
    Def {
        id: "search:replace",
        run: |app| {
            app.require_writable()?;
            app.prompt(crate::app::PromptKind::Replace);
            Ok(())
        },
        ..PLAIN
    },
];
