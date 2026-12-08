//! Text editing: undo, clipboard, typing keys, indentation, multiple cursors, completion.

use crate::{
    app::{App, Item},
    buffer::{Buffer, Selection},
    edit::ChangeSet,
    editing::Indentation,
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
pub(super) fn indent_items(
    app: &App,
    apply: fn(&mut App, Indentation) -> Result<(), String>,
) -> Vec<Item> {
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
pub(super) fn set_indent_style(app: &mut App, indent: Indentation) -> Result<(), String> {
    app.buffer_mut().set_indentation(indent);
    app.info(format!("Indent style: {}", indent_label(indent)));
    Ok(())
}

/// `edit:reindent` picks: rewrites every line's leading whitespace, then sets the indent.
pub(super) fn reindent(app: &mut App, indent: Indentation) -> Result<(), String> {
    app.require_writable()?;
    edit_limited(app, |buffer, limit| buffer.reindent(indent, limit))?;
    app.info(format!("Reindented to {}", indent_label(indent)));
    Ok(())
}

/// Runs a buffer edit with the configured undo limit.
pub(super) fn edit_limited(
    app: &mut App,
    edit: impl FnOnce(&mut Buffer, usize) -> Option<ChangeSet>,
) -> Result<(), String> {
    let limit = app.config.settings.editor.undo_limit;
    app.edit_buffer(|buffer, _| edit(buffer, limit));
    Ok(())
}

/// Shared by `edit:copy` and `edit:cut`. Without a selection both act on the cursor lines.
pub(super) fn copy_or_cut(app: &mut App, cut: bool) -> Result<(), String> {
    if cut {
        app.require_writable()?;
    }
    let limit = app.config.settings.editor.undo_limit;
    if let Some(text) = app.buffer().clipboard_text() {
        if app.buffer().has_selection() {
            let pieces = app.buffer().selected_pieces();
            app.clipboard.set_with_pieces(text, pieces);
        } else {
            let lines = app.buffer().cursor_line_pieces();
            app.clipboard.set_line_copy(text, lines);
        }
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
    if let Ok(canonical_cwd) = crate::paths::canonicalize(cwd)
        && let Ok(rel) = path.strip_prefix(&canonical_cwd)
        && !rel.as_os_str().is_empty()
    {
        return rel.to_path_buf();
    }
    path.to_path_buf()
}

/// Returns `buffer`'s path for display (relative to `cwd` when possible), if it has one.
fn buffer_path_prefix(buffer: &Buffer, cwd: Option<&Path>) -> Option<String> {
    buffer.path.as_deref().map(|path| {
        relative_or_absolute_path(path, cwd)
            .to_string_lossy()
            .into_owned()
    })
}

/// Returns the cursor and selection ranges of `buffer` in document order.
fn sorted_ranges(buffer: &Buffer) -> Vec<std::ops::Range<usize>> {
    let mut ranges: Vec<_> = buffer
        .selections()
        .iter()
        .copied()
        .map(Selection::range)
        .collect();
    ranges.sort_unstable_by_key(|range| (range.start, range.end));
    ranges
}

/// Formats `buffer`'s cursors and selections in document order as
/// `[<path>:]<line>:<col>[..<end_line>:<end_col>]`, joined with `,`.
fn format_buffer_positions(buffer: &Buffer, cwd: Option<&Path>) -> String {
    let prefix = buffer_path_prefix(buffer, cwd);
    let text = buffer.text();
    sorted_ranges(buffer)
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

/// Formats `buffer`'s cursors and selections as line references, joined with `,`:
/// `[<path>:]<line>` for a cursor or single-line selection, and `[<path>:]<start>-<end>`
/// for a multi-line selection. A selection ending at column 1 does not include that line.
fn format_buffer_lines(buffer: &Buffer, cwd: Option<&Path>) -> String {
    let prefix = buffer_path_prefix(buffer, cwd);
    let text = buffer.text();
    let mut refs: Vec<String> = sorted_ranges(buffer)
        .into_iter()
        .map(|range| {
            let start_line = text.char_to_line(range.start) + 1;
            let mut end_line = text.char_to_line(range.end) + 1;
            if !range.is_empty() && range.end == text.line_to_char(end_line - 1) {
                end_line -= 1;
            }
            let loc = if end_line <= start_line {
                format!("{start_line}")
            } else {
                format!("{start_line}-{end_line}")
            };
            match &prefix {
                Some(path) => format!("{path}:{loc}"),
                None => loc,
            }
        })
        .collect();
    refs.dedup();
    refs.join(",")
}

/// `edit:copy_pos`: copies the buffer path and cursor or selection positions to the clipboard.
pub(super) fn copy_pos(app: &mut App) -> Result<(), String> {
    let cwd = std::env::current_dir().ok();
    let formatted = format_buffer_positions(app.buffer(), cwd.as_deref());
    app.clipboard.set(formatted.clone());
    app.info(format!("Copied {formatted}"));
    Ok(())
}

/// `edit:copy_linum`: copies the buffer path and cursor or selection lines (`path:5`, `path:5-20`).
pub(super) fn copy_linum(app: &mut App) -> Result<(), String> {
    let cwd = std::env::current_dir().ok();
    let formatted = format_buffer_lines(app.buffer(), cwd.as_deref());
    app.clipboard.set(formatted.clone());
    app.info(format!("Copied {formatted}"));
    Ok(())
}
#[cfg(test)]
mod tests;
