//! Text editing: undo, clipboard, typing keys, indentation, multiple cursors, completion.

use super::{Def, PLAIN};
use crate::{
    app::{App, Doc, Item, Popup, objects::CharInput},
    buffer::{Buffer, Direction, Selection},
    edit::ChangeSet,
    editing::Indentation,
    popup::{
        Anchor, Dismiss,
        input::{InputAction, TextAction},
    },
};
use ropey::Rope;
use std::path::{Path, PathBuf};

/// How an indent is named in messages and pickers, such as `Tabs` or `Spaces: 4`.
fn indent_label(indent: Indentation) -> String {
    if indent.tabs {
        "Tabs".into()
    } else {
        format!("Spaces: {}", indent.width)
    }
}

/// Rows for the indent pickers: tabs, then spaces 1 to 8. The buffer's current indent is
/// marked. `apply` runs when a row is picked. Tabs keep the buffer's tab width.
fn indent_items(app: &App, apply: fn(&mut App, Indentation) -> Result<(), String>) -> Vec<Item> {
    let current = app.buffer().indentation();
    std::iter::once(Indentation {
        tabs: true,
        width: current.width,
    })
    .chain((1..=8).map(|width| Indentation { tabs: false, width }))
    .map(|indent| {
        let marked = indent.tabs == current.tabs && (indent.tabs || indent.width == current.width);
        Item {
            label: indent_label(indent),
            detail: marked.then(|| "current".to_owned()),
            kind: None,
            preview: None,
            action: Box::new(move |app: &mut App| apply(app, indent)),
        }
    })
    .collect()
}

/// `buffer:indent_style` picks: only the setting changes, not the text.
fn set_indent_style(app: &mut App, indent: Indentation) -> Result<(), String> {
    app.buffer_mut().set_indentation(indent);
    app.info(format!("Indent style: {}", indent_label(indent)));
    Ok(())
}

/// `edit:reindent` picks: rewrites every line's leading whitespace, then sets the indent.
fn reindent(app: &mut App, indent: Indentation) -> Result<(), String> {
    app.require_writable()?;
    edit_limited(app, |buffer, limit| buffer.reindent(indent, limit))?;
    app.info(format!("Reindented to {}", indent_label(indent)));
    Ok(())
}

/// Runs a buffer edit with the configured undo limit.
fn edit_limited(
    app: &mut App,
    edit: impl FnOnce(&mut Buffer, usize) -> Option<ChangeSet>,
) -> Result<(), String> {
    let limit = app.config.settings.editor.undo_limit;
    app.edit_buffer(|buffer, _| edit(buffer, limit));
    Ok(())
}

/// Shared by `edit:copy` and `edit:cut`. Without a selection both act on the cursor lines.
fn copy_or_cut(app: &mut App, cut: bool) -> Result<(), String> {
    if cut {
        app.require_writable()?;
    }
    let limit = app.config.settings.editor.undo_limit;
    if let Some(text) = app.buffer().clipboard_text() {
        let pieces = app.buffer().selected_pieces();
        app.clipboard.set_with_pieces(text, pieces);
        if cut {
            app.edit_buffer(|buffer, _| buffer.cut_selection(limit));
        }
    }
    Ok(())
}

/// Returns the 1-based line number and 1-based char index on that line for `offset`.
fn one_based_pos(text: &Rope, offset: usize) -> (usize, usize) {
    let line = text.char_to_line(offset);
    let col = offset - text.line_to_char(line);
    (line + 1, col + 1)
}

/// Returns `path` relative to `cwd` when it lies inside `cwd`, otherwise `path` unchanged.
fn relative_or_absolute_path(path: &Path, cwd: Option<&Path>) -> PathBuf {
    let Some(cwd) = cwd else {
        return path.to_path_buf();
    };
    if let Ok(rel) = path.strip_prefix(cwd)
        && !rel.as_os_str().is_empty()
    {
        return rel.to_path_buf();
    }
    if let Ok(canonical_cwd) = std::fs::canonicalize(cwd)
        && let Ok(rel) = path.strip_prefix(&canonical_cwd)
        && !rel.as_os_str().is_empty()
    {
        return rel.to_path_buf();
    }
    path.to_path_buf()
}

/// Formats `buffer`'s cursors and selections in document order as
/// `[<path>:]<line>:<col>[..<end_line>:<end_col>]`, joined with `,`.
fn format_buffer_positions(buffer: &Buffer, cwd: Option<&Path>) -> String {
    let prefix = buffer.path.as_deref().map(|path| {
        relative_or_absolute_path(path, cwd)
            .to_string_lossy()
            .into_owned()
    });
    let text = buffer.text();
    let mut ranges: Vec<_> = buffer
        .selections()
        .iter()
        .copied()
        .map(Selection::range)
        .collect();
    ranges.sort_unstable_by_key(|range| (range.start, range.end));
    ranges
        .into_iter()
        .map(|range| {
            let (start_line, start_col) = one_based_pos(text, range.start);
            let loc = if range.is_empty() {
                format!("{start_line}:{start_col}")
            } else {
                let (end_line, end_col) = one_based_pos(text, range.end);
                format!("{start_line}:{start_col}..{end_line}:{end_col}")
            };
            match &prefix {
                Some(path) => format!("{path}:{loc}"),
                None => loc,
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// `edit:copy_pos`: copies the buffer path and cursor or selection positions to the clipboard.
fn copy_pos(app: &mut App) -> Result<(), String> {
    let cwd = std::env::current_dir().ok();
    let formatted = format_buffer_positions(app.buffer(), cwd.as_deref());
    app.clipboard.set(formatted.clone());
    app.info(format!("Copied {formatted}"));
    Ok(())
}

pub const COMMANDS: &[Def] = &[
    Def {
        id: "edit:undo",
        input: Some(InputAction::Text(TextAction::Undo)),
        run: |app| {
            app.edit_buffer(|buffer, _| buffer.history(false));
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "edit:redo",
        input: Some(InputAction::Text(TextAction::Redo)),
        run: |app| {
            app.edit_buffer(|buffer, _| buffer.history(true));
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "edit:copy",
        input: Some(InputAction::Text(TextAction::Copy)),
        run: |app| copy_or_cut(app, false),
        behavior: [Some("Copy cursor lines"), Some("Copy selected ranges")],
        ..PLAIN
    },
    Def {
        id: "edit:copy_pos",
        run: copy_pos,
        behavior: [Some("Copy cursor position"), Some("Copy selection range")],
        ..PLAIN
    },
    Def {
        id: "edit:cut",
        input: Some(InputAction::Text(TextAction::Cut)),
        run: |app| copy_or_cut(app, true),
        behavior: [Some("Cut cursor lines"), Some("Cut selected ranges")],
        ..PLAIN
    },
    Def {
        id: "edit:paste",
        input: Some(InputAction::Text(TextAction::Paste)),
        run: |app| {
            if let Some(text) = app.clipboard.get() {
                app.insert_text(&text);
            }
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "edit:backspace",
        input: Some(InputAction::Text(TextAction::Backspace)),
        run: |app| edit_limited(app, |buffer, limit| buffer.delete(true, limit)),
        behavior: [None, Some("Delete selected ranges")],
        ..PLAIN
    },
    Def {
        id: "edit:delete",
        input: Some(InputAction::Text(TextAction::Delete)),
        run: |app| edit_limited(app, |buffer, limit| buffer.delete(false, limit)),
        behavior: [None, Some("Delete selected ranges")],
        ..PLAIN
    },
    Def {
        id: "edit:newline",
        run: |app| {
            let limit = app.config.settings.editor.undo_limit;
            app.edit_buffer(|buffer, syntax| {
                buffer.enter(limit, |text, position| {
                    syntax.is_none_or(|syntax| syntax.is_code_at(text, position))
                })
            });
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "edit:tab",
        run: |app| edit_limited(app, |buffer, limit| buffer.tab(limit)),
        ..PLAIN
    },
    Def {
        id: "edit:indent_lines",
        run: |app| edit_limited(app, |buffer, limit| buffer.indent_lines(false, limit)),
        ..PLAIN
    },
    Def {
        id: "edit:unindent_lines",
        run: |app| edit_limited(app, |buffer, limit| buffer.indent_lines(true, limit)),
        ..PLAIN
    },
    Def {
        id: "select:inside",
        run: |app| {
            app.start_object(false);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "select:around",
        run: |app| {
            app.start_object(true);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "surround:add",
        run: |app| {
            app.require_writable()?;
            app.start_surround(CharInput::SurroundAdd);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "surround:replace",
        run: |app| {
            app.require_writable()?;
            app.start_surround(CharInput::SurroundFrom);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "surround:delete",
        run: |app| {
            app.require_writable()?;
            app.start_surround(CharInput::SurroundDelete);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "buffer:indent_style",
        run: |app| {
            let items = indent_items(app, set_indent_style);
            app.choice("Indent style", items);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "edit:reindent",
        run: |app| {
            app.require_writable()?;
            let items = indent_items(app, reindent);
            app.choice("Reindent to", items);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "edit:show_indentation",
        run: |app| {
            app.popup = Some(Popup::Doc(Doc {
                title: "Indentation",
                text: app.buffer().indentation().label(),
                anchor: Anchor::Corner,
                markdown: false,
                dismiss: Dismiss::Enter,
            }));
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "edit:add_cursor_up",
        run: |app| {
            app.buffer_mut().add_cursor(Direction::Up);
            app.focus_cursor();
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "edit:add_cursor_down",
        run: |app| {
            app.buffer_mut().add_cursor(Direction::Down);
            app.focus_cursor();
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "edit:single_cursor",
        run: |app| {
            let head = app.buffer().selections()[0].head;
            app.buffer_mut()
                .set_selections(vec![Selection::cursor(head)]);
            app.focus_cursor();
            // Esc in normal editing dismisses every notice, not just the newest.
            app.clear_notices();
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "edit:select_all",
        input: Some(InputAction::Text(TextAction::SelectAll)),
        run: |app| {
            let end = app.buffer().text().len_chars();
            app.buffer_mut().set_selections(vec![Selection {
                anchor: 0,
                head: end,
            }]);
            app.focus_cursor();
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "edit:complete",
        run: |app| {
            app.show_completion(None);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        // Accepts the open completion, or opens one when none is showing.
        id: "edit:complete_or_accept",
        run: |app| {
            if app.completing() {
                app.finish_completion(false);
            } else {
                app.show_completion(None);
            }
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "edit:format",
        run: |app| {
            app.require_writable()?;
            app.format_document()
        },
        ..PLAIN
    },
    Def {
        id: "edit:toggle_comment",
        run: |app| {
            app.require_writable()?;
            let (line, block) = app.buffer().comment_tokens();
            if line.is_none() && block.is_none() {
                return Err("No comment token for this language".into());
            }
            edit_limited(app, |buffer, limit| buffer.toggle_comment(limit))
        },
        behavior: [
            Some("Toggle line comments"),
            Some("Toggle comments on selected lines"),
        ],
        ..PLAIN
    },
    Def {
        id: "edit:delete_word_forward",
        input: Some(InputAction::Text(TextAction::DeleteWordForward)),
        run: |app| {
            edit_limited(app, |buffer, limit| {
                buffer.delete_to(Direction::WordRight, limit)
            })
        },
        ..PLAIN
    },
    Def {
        id: "edit:delete_word_backward",
        input: Some(InputAction::Text(TextAction::DeleteWordBackward)),
        run: |app| {
            edit_limited(app, |buffer, limit| {
                buffer.delete_to(Direction::WordLeft, limit)
            })
        },
        ..PLAIN
    },
    Def {
        id: "edit:cut_to_line_end",
        input: Some(InputAction::Text(TextAction::CutToEnd)),
        run: |app| {
            app.require_writable()?;
            let text = app.buffer().text_to_line_end();
            app.clipboard.set(text);
            edit_limited(app, |buffer, limit| {
                buffer.delete_to(Direction::LineEnd, limit)
            })
        },
        ..PLAIN
    },
    Def {
        id: "edit:move_lines_up",
        run: |app| edit_limited(app, |buffer, limit| buffer.move_lines(false, limit)),
        ..PLAIN
    },
    Def {
        id: "edit:move_lines_down",
        run: |app| edit_limited(app, |buffer, limit| buffer.move_lines(true, limit)),
        ..PLAIN
    },
    Def {
        id: "edit:join_below",
        run: |app| edit_limited(app, |buffer, limit| buffer.join_lines(false, limit)),
        ..PLAIN
    },
    Def {
        id: "edit:join_above",
        run: |app| edit_limited(app, |buffer, limit| buffer.join_lines(true, limit)),
        ..PLAIN
    },
    Def {
        // First press selects the word under the cursor. Later presses add the next match.
        id: "edit:select_next_occurrence",
        run: |app| {
            if !app.buffer_mut().select_next_occurrence() {
                return Err("No word or further occurrence to select".into());
            }
            app.focus_cursor();
            Ok(())
        },
        ..PLAIN
    },
];

#[cfg(test)]
mod tests;
