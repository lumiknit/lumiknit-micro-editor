//! Panes, view settings, git, and notifications.

use super::{Def, PLAIN};
use crate::{layout::LineNumbers, pane::Split};

pub const COMMANDS: &[Def] = &[
    Def {
        id: "pane:split_side_by_side",
        run: |app| {
            app.set_split(Split::SideBySide);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "pane:split_stacked",
        run: |app| {
            app.set_split(Split::Stacked);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "pane:focus_other",
        run: |app| {
            app.focus_pane(1 - app.active_pane());
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "pane:close",
        run: |app| app.close_pane(),
        ..PLAIN
    },
    Def {
        id: "view:redraw",
        run: |app| {
            app.redraw = true;
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "git:refresh",
        run: |app| {
            if !app.config.settings.git.enabled {
                return Err("Git gutter is disabled".into());
            }
            for index in 0..app.documents.len() {
                app.refresh_git(index);
            }
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "view:focus_cursor",
        run: |app| {
            app.focus_cursor();
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "view:toggle_wrap",
        run: |app| {
            app.config.settings.view.wrap = !app.config.settings.view.wrap;
            if app.panes.comparison.is_some() {
                app.info("Wrap setting updated for regular panes. Diff uses one row per line.");
            }
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "view:cycle_line_numbers",
        run: |app| {
            let numbers = &mut app.config.settings.view.line_numbers;
            *numbers = match *numbers {
                LineNumbers::Absolute => LineNumbers::Relative,
                LineNumbers::Relative => LineNumbers::Off,
                LineNumbers::Off => LineNumbers::Absolute,
            };
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "view:toggle_notifications",
        run: |app| {
            app.toggle_notices();
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "view:clear_notifications",
        run: |app| {
            app.clear_notices();
            Ok(())
        },
        ..PLAIN
    },
];
