use super::screen::{Row, Style};
use crate::{
    app::{App, buffer_marker, commands::Cmd},
    buffer::Buffer,
    config::StatusItem,
    editing::Indentation,
    lsp::Severity,
    text::display_width,
};
use std::{
    ops::Range,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) type StatusHits = Vec<(Range<usize>, StatusItem)>;

/// Frames of the language server spinner. Each lasts 100 ms.
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// Longest server title shown in the status line, in characters.
const TITLE_CHARS: usize = 24;

struct Entry {
    item: Option<StatusItem>,
    /// Pieces of the text, each with its own style. `None` uses the row's style.
    parts: Vec<(String, Option<Style>)>,
    /// Whether the last part is cut from the left, keeping its end, when there is no room.
    truncate_left: bool,
}

impl Entry {
    fn plain(text: String) -> Self {
        Self {
            item: None,
            parts: vec![(text, None)],
            truncate_left: false,
        }
    }

    fn width(&self) -> usize {
        self.parts
            .iter()
            .map(|(text, _)| display_width(text, 4))
            .sum()
    }
}

/// Cells between two status entries, and between the left and right groups.
const SEPARATOR: usize = 1;

fn total_width(entries: &[Entry]) -> usize {
    entries.iter().map(Entry::width).sum::<usize>() + SEPARATOR * entries.len().saturating_sub(1)
}

/// One pane's status row. `cwd` is the working directory of the frame, which paths are shown
/// relative to.
pub(super) fn status_row(
    app: &App,
    pane: usize,
    cursor: (usize, usize),
    selections: (usize, bool),
    width: usize,
    cwd: Option<&Path>,
) -> (Row, StatusHits) {
    let active = pane == app.active_pane();
    let buffer = app.pane_buffer(pane);
    let saved = app.showing_saved(pane);
    let (line, column) = cursor;
    let (count, selected) = selections;
    let render = |items: &[StatusItem], full_path| -> Vec<Entry> {
        items
            .iter()
            .filter_map(|&item| {
                let entry = match item {
                    StatusItem::File | StatusItem::Path => {
                        file_entry(buffer, full_path && matches!(item, StatusItem::Path), cwd)
                    }
                    StatusItem::Pos => Entry::plain(format!("{}:{}", line + 1, column + 1)),
                    StatusItem::IndentStyle => Entry::plain(indent_text(buffer.indentation())),
                    StatusItem::GotoPalette => Entry::plain(format!(
                        "{} Go to",
                        app.shortcut(Cmd::NavGotoPalette, selected)?
                    )),
                    StatusItem::Lsp => lsp_entry(app)?,
                    StatusItem::Diagnostics => diagnostics_entry(app, pane)?,
                    // A lone cursor is not shown. A lone selection shows `1 sel`. Several
                    // cursors show `n cur`, or `n sel` once any of them selects text.
                    StatusItem::Selections => match (count, selected) {
                        (1, false) => return None,
                        (_, true) => Entry::plain(format!("{count} sel")),
                        (_, false) => Entry::plain(format!("{count} cur")),
                    },
                    StatusItem::Format => format_entry(app, buffer)?,
                    StatusItem::Help => return None,
                };
                Some(Entry {
                    item: Some(item),
                    ..entry
                })
            })
            .collect()
    };
    let (left_items, right_items) = app.status_items();
    // While a popup covers the notification overlay, or the overlay is hidden, the newest
    // notice is shown here so that errors raised inside the popup stay visible.
    let notice = (active && (app.popup.is_some() || !app.notices_visible()))
        .then(|| app.latest_notice())
        .flatten()
        .map(|notice| notice.text.lines().next().unwrap_or_default().to_owned());
    let render_left = |full_path| {
        let mut entries = if let Some(text) = &notice {
            vec![Entry::plain(text.clone())]
        } else {
            render(left_items, full_path)
        };
        if saved || buffer.is_report() {
            entries.insert(
                0,
                Entry::plain(if saved { "Saved" } else { "Read-only" }.into()),
            );
        }
        entries
    };
    let path_requested = left_items
        .iter()
        .chain(right_items)
        .any(|item| matches!(item, StatusItem::Path));
    let mut left = render_left(path_requested);
    let mut right = render(right_items, path_requested);
    let style = if active {
        Style::Reverse
    } else {
        Style::InactiveStatus
    };
    let mut gap = if left.is_empty() || right.is_empty() {
        0
    } else {
        SEPARATOR
    };
    if path_requested && total_width(&left) + gap + total_width(&right) > width {
        left = render_left(false);
        right = render(right_items, false);
    }
    let left_width = total_width(&left);
    let mut right = right.as_slice();
    let mut right_width = total_width(right);
    while right.len() > 1 && left_width + gap + right_width > width {
        right_width = right_width.saturating_sub(right[0].width() + 2);
        right = &right[1..];
    }
    if !left.is_empty() && !right.is_empty() && right_width + gap >= width {
        right = &[];
        right_width = 0;
        gap = 0;
    }
    let right_width = right_width.min(width);
    let left_end = width.saturating_sub(right_width + gap);
    for entry in &mut left {
        fit_left(entry, left_end);
    }
    let mut row = Row::default();
    let mut hits = Vec::new();
    paint(&mut row, &mut hits, &left, left_end, style);
    row.spaces(width.saturating_sub(right_width + row.cells), style);
    paint(&mut row, &mut hits, right, width, style);
    row.spaces(width.saturating_sub(row.cells), style);
    (row, hits)
}

/// Cuts the last part of `entry` from the left when it is wider than `budget` cells.
fn fit_left(entry: &mut Entry, budget: usize) {
    if !entry.truncate_left || entry.width() <= budget {
        return;
    }
    let Some((last, head)) = entry.parts.split_last_mut() else {
        return;
    };
    let fixed: usize = head.iter().map(|(text, _)| display_width(text, 4)).sum();
    let room = budget.saturating_sub(fixed).max(1);
    let mut kept = Vec::new();
    let mut cells = 0;
    for ch in last.0.chars().rev() {
        let w = display_width(&ch.to_string(), 4);
        if cells + w > room - 1 {
            break;
        }
        cells += w;
        kept.push(ch);
    }
    last.0 = format!("…{}", kept.iter().rev().collect::<String>());
}

fn paint(row: &mut Row, hits: &mut StatusHits, entries: &[Entry], end: usize, style: Style) {
    for (index, entry) in entries.iter().enumerate() {
        if index != 0 {
            row.spaces(SEPARATOR.min(end.saturating_sub(row.cells)), style);
        }
        let start = row.cells;
        let mut room = entry.width().min(end.saturating_sub(start));
        let mut written = 0;
        for (text, part_style) in &entry.parts {
            if room == 0 {
                break;
            }
            // `fill` pads to its width, so give each part only its own width; otherwise the
            // first part (the buffer marker) pads out the whole entry.
            let part = display_width(text, 4).min(room);
            let cells = row.fill(text, part, part_style.unwrap_or(style));
            written += cells;
            room -= cells.min(room);
        }
        if let Some(item) = entry.item
            && written != 0
        {
            hits.push((start..start + written, item));
        }
        if row.cells == end {
            break;
        }
    }
}

fn indent_text(indent: Indentation) -> String {
    format!(
        "{} {}",
        if indent.tabs { "Tab" } else { "Spc" },
        indent.width
    )
}

/// The buffer's state marker, then its name or path. `full_path` shows the path relative to
/// `cwd`, and otherwise only the file name.
fn file_entry(buffer: &Buffer, full_path: bool, cwd: Option<&Path>) -> Entry {
    let name = buffer.path.as_ref().map_or_else(
        || buffer.title(),
        |path| {
            if full_path {
                relative_path(path, cwd).to_string_lossy().into_owned()
            } else {
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            }
        },
    );
    // The marker keeps the status line style: a themed style replaced the status colors
    // (dropping the reverse) and looked inverted.
    Entry {
        item: None,
        parts: vec![(format!("{} {name}", buffer_marker(buffer)), None)],
        truncate_left: true,
    }
}

/// The language server spinner and its title, while a server starts or reports progress.
fn lsp_entry(app: &App) -> Option<Entry> {
    let title = app.lsp_progress_title()?;
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis());
    let frame = SPINNER[(millis / 100 % 10) as usize];
    let title = if title.chars().count() > TITLE_CHARS {
        let head: String = title.chars().take(TITLE_CHARS - 1).collect();
        format!("{head}…")
    } else {
        title
    };
    Some(Entry::plain(format!("{frame} {title}")))
}

/// Error and warning counts of the pane's buffer. Hidden when there are neither.
fn diagnostics_entry(app: &App, pane: usize) -> Option<Entry> {
    let diagnostics = app.pane_diagnostics(pane)?;
    let count = |severity| {
        diagnostics
            .as_slice()
            .iter()
            .filter(|item| item.severity == severity)
            .count()
    };
    let (errors, warnings) = (count(Severity::Error), count(Severity::Warning));
    if errors == 0 && warnings == 0 {
        return None;
    }
    let mut parts = Vec::new();
    if errors > 0 {
        // The status row is reverse video. Reverse here too, so the theme's fg shows as the
        // background, as it does for the rest of the row.
        let style = app
            .theme()
            .style("diagnostic.error")
            .map(|style| Style::Themed(style.with_reverse()));
        parts.push((format!("E{errors}"), style));
    }
    if warnings > 0 {
        if errors > 0 {
            parts.push((" ".into(), None));
        }
        let style = app
            .theme()
            .style("diagnostic.warning")
            .map(|style| Style::Themed(style.with_reverse()));
        parts.push((format!("W{warnings}"), style));
    }
    Some(Entry {
        item: None,
        parts,
        truncate_left: false,
    })
}

/// The encoding, `CRLF`, and the indentation when it differs from `languages.default`.
/// Hidden when all three are the defaults.
fn format_entry(app: &App, buffer: &Buffer) -> Option<Entry> {
    let mut pieces = Vec::new();
    // UTF-8 is the default, so only other encodings (and a UTF-8 BOM) are named.
    let encoding = buffer.encoding();
    if !encoding.is_utf8() || encoding.bom {
        pieces.push(encoding.name().to_owned());
    }
    if buffer.crlf() {
        pieces.push("CRLF".to_owned());
    }
    if !app.indent_is_default(buffer) {
        pieces.push(indent_text(buffer.indentation()));
    }
    (!pieces.is_empty()).then(|| Entry::plain(pieces.join(" ")))
}

fn relative_path(path: &Path, cwd: Option<&Path>) -> PathBuf {
    let Some(cwd) = cwd else {
        return path.to_owned();
    };
    for (depth, parent) in cwd.ancestors().enumerate() {
        if let Ok(rest) = path.strip_prefix(parent) {
            let mut relative = PathBuf::new();
            for _ in 0..depth {
                relative.push("..");
            }
            relative.push(rest);
            return relative;
        }
    }
    path.to_owned()
}
