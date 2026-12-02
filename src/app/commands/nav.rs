//! Cursor movement, selection, jumps, paging, and the palettes.

use super::{Def, PLAIN};
use crate::{
    app::{App, PromptKind},
    buffer::{Direction, Selection},
    popup::input::{HALF_PAGE_ROWS, InputAction, Motion, PAGE_ROWS, TextAction},
    textutil::parse_location,
};
use ropey::Rope;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

/// Rows of the active pane that `nav:window_*` can put the cursor on.
#[derive(Clone, Copy)]
enum WindowRow {
    Top,
    Center,
    Bottom,
}

/// The run of path or URL characters around `offset`, on its line. A trailing `.` or `:`
/// is left out, so `see main.rs:3.` gives `main.rs:3`.
fn token_at(text: &Rope, offset: usize) -> String {
    let is_token = |ch: char| {
        !ch.is_whitespace()
            && !matches!(
                ch,
                '"' | '\'' | '`' | '<' | '>' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';'
            )
    };
    let line = text.char_to_line(offset);
    let start = text.line_to_char(line);
    let chars: Vec<char> = text
        .line(line)
        .chars()
        .filter(|&ch| ch != '\n' && ch != '\r')
        .collect();
    let mut at = (offset - start).min(chars.len());
    if at == chars.len() || !is_token(chars[at]) {
        // The cursor may sit just after the token.
        if at == 0 || !is_token(chars[at - 1]) {
            return String::new();
        }
        at -= 1;
    }
    let mut from = at;
    while from > 0 && is_token(chars[from - 1]) {
        from -= 1;
    }
    let mut to = at;
    while to < chars.len() && is_token(chars[to]) {
        to += 1;
    }
    chars[from..to]
        .iter()
        .collect::<String>()
        .trim_end_matches(['.', ':'])
        .to_owned()
}

/// Opens a URL with the system opener. Its output is dropped, so it stays off the screen.
fn open_url(url: &str) -> Result<(), String> {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let child = std::process::Command::new(opener)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("{opener}: {error}"))?;
    reap_in_background(child);
    Ok(())
}

/// Waits for `child` on a background thread. Dropping a `Child` without waiting leaves a
/// zombie process until the editor exits, so every detached child is reaped this way.
fn reap_in_background(mut child: std::process::Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
}

#[cfg(all(test, unix))]
mod reap_tests {
    use super::reap_in_background;
    use std::{process::Command, time::Duration};

    #[test]
    fn detached_child_is_reaped() {
        let child = Command::new("true").spawn().expect("spawn true");
        let pid = child.id();
        reap_in_background(child);
        // `ps` prints nothing once the process is gone. A zombie still shows with state `Z`.
        for _ in 0..200 {
            let stat = Command::new("ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .expect("run ps");
            if stat.stdout.trim_ascii().is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("child {pid} stayed as a zombie");
    }
}

fn parse_number(text: &str, what: &str) -> Result<usize, String> {
    text.parse()
        .map_err(|_| format!("Not a {what} number: {text}"))
}

impl App {
    /// Goes to the 1-based line typed at the `nav:goto_line` prompt. Empty goes to the start.
    pub(in crate::app) fn goto_line_input(&mut self, input: &str) -> Result<(), String> {
        let text = input.trim();
        if text.is_empty() {
            return self.move_by(Direction::Start, false);
        }
        let line = parse_number(text, "line")?;
        let previous = self.location();
        self.finish_jump(previous, Some(line));
        Ok(())
    }

    /// Goes to the 1-based column typed at the `nav:goto_column` prompt, on the cursor's line.
    pub(in crate::app) fn goto_column_input(&mut self, input: &str) -> Result<(), String> {
        let text = input.trim();
        let column = if text.is_empty() {
            1
        } else {
            parse_number(text, "column")?
        };
        let previous = self.location();
        let buffer = self.buffer_mut();
        let line = buffer.text().char_to_line(buffer.selections()[0].head) + 1;
        buffer.move_to_position(line, column);
        self.focus_cursor();
        self.record_jump(previous);
        Ok(())
    }

    /// Moves the cursor to the top, middle, or bottom visible line of the active pane. The
    /// cursor goes to the start of that line.
    fn goto_window_row(&mut self, row: WindowRow) -> Result<(), String> {
        let view = self.active_view();
        let top = view.top_line();
        let height = view.text_height.max(1);
        let offset = match row {
            WindowRow::Top => 0,
            WindowRow::Center => (height - 1) / 2,
            WindowRow::Bottom => height - 1,
        };
        let last = self.buffer().text().len_lines() - 1;
        self.buffer_mut().move_to_line((top + offset).min(last) + 1);
        self.focus_cursor();
        Ok(())
    }

    /// `nav:open_under_cursor`: opens the URL or the file path, with optional `:line:col`,
    /// that the selection or the text under the cursor names. Relative paths are taken from
    /// the buffer's folder.
    fn open_under_cursor(&mut self) -> Result<(), String> {
        let buffer = self.buffer();
        let head = buffer.selections()[0].head;
        let target = if buffer.has_selection() {
            buffer
                .text()
                .slice(buffer.selections()[0].range())
                .to_string()
        } else {
            token_at(buffer.text(), head)
        };
        let target = target.trim();
        if target.is_empty() || target.contains('\n') {
            return Err("No path or URL under the cursor".into());
        }
        if target.starts_with("http://") || target.starts_with("https://") {
            open_url(target)?;
            self.info(format!("Opened {target}"));
            return Ok(());
        }
        let (file, line, column) = parse_location(target);
        let path = Path::new(file);
        let path = if path.is_absolute() || file.starts_with('~') {
            crate::app::resolve_path(path)?
        } else {
            let folder = self
                .buffer()
                .path
                .as_deref()
                .and_then(Path::parent)
                .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
            crate::app::resolve_path(&folder.join(path))?
        };
        if !path.is_file() {
            return Err(format!("No file or URL named {file}"));
        }
        self.open_file(&path, line)?;
        if let (Some(line), Some(column)) = (line, column) {
            self.buffer_mut().move_to_position(line, column);
            self.focus_cursor();
        }
        Ok(())
    }

    /// `nav:last_change`: the cursor goes to where the last edit in this buffer left it.
    fn goto_last_change(&mut self) -> Result<(), String> {
        let Some(offset) = self.documents[self.active_document()].last_change else {
            return Err("No edits in this buffer".into());
        };
        let previous = self.location();
        let offset = offset.min(self.buffer().text().len_chars());
        self.set_cursor(offset);
        self.record_jump(previous);
        Ok(())
    }

    /// Wrap width for vertical and word motions in the active pane, or `None` for no wrap.
    fn motion_wrap(&mut self) -> Option<usize> {
        let width = self.active_view().text_width;
        (self.panes.comparison.is_none() && self.config.settings.view.wrap && width > 0)
            .then_some(width)
    }

    /// Moves every cursor. Extending keeps the anchor. Jumps to the buffer start or end
    /// are recorded in the jump history.
    fn move_by(&mut self, direction: Direction, extend: bool) -> Result<(), String> {
        let previous = (!extend && matches!(direction, Direction::Start | Direction::End))
            .then(|| self.location());
        let wrap = self.motion_wrap();
        self.buffer_mut().move_cursor(direction, extend, wrap);
        self.focus_cursor();
        if let Some(previous) = previous {
            self.record_jump(previous);
        }
        Ok(())
    }

    /// Page motion. A page is the visible height, or half of it.
    fn move_page(&mut self, down: bool, half: bool, extend: bool) -> Result<(), String> {
        let height = self.active_view().text_height.max(1);
        let lines = if half { (height / 2).max(1) } else { height };
        let wrap = self.motion_wrap();
        self.buffer_mut().move_pages(down, lines, extend, wrap);
        self.focus_cursor();
        Ok(())
    }

    /// `nav:matching_bracket`: moves to the bracket that pairs with the one at the cursor.
    fn goto_matching_bracket(&mut self) -> Result<(), String> {
        let Some(target) = self.buffer().matching_bracket() else {
            return Err("No matching bracket".into());
        };
        self.buffer_mut()
            .set_selections(vec![Selection::cursor(target)]);
        self.focus_cursor();
        Ok(())
    }

    /// `ts:smart_expand`: grows each selection to the next enclosing syntax node. The
    /// previous selections are kept so `ts:smart_shrink` can go back.
    fn smart_expand(&mut self) -> Result<(), String> {
        if self.showing_saved(self.active_pane()) {
            return Err("Tree-sitter grammar unavailable for this buffer".into());
        }
        let index = self.active_document();
        let previous = self.documents[index].buffer.selections().to_vec();
        let document = &mut self.documents[index];
        let Some(syntax) = &mut document.syntax else {
            return Err("Tree-sitter grammar unavailable for this buffer".into());
        };
        let selections = document
            .buffer
            .selections()
            .iter()
            .copied()
            .map(|selection| {
                syntax
                    .expand(document.buffer.text(), selection.range())
                    .map_or(selection, |range| {
                        if selection.anchor <= selection.head {
                            Selection {
                                anchor: range.start,
                                head: range.end,
                            }
                        } else {
                            Selection {
                                anchor: range.end,
                                head: range.start,
                            }
                        }
                    })
            })
            .collect();
        document.buffer.set_selections(selections);
        let expanded = document.buffer.selections().to_vec();
        self.expand_stack.push((expanded, previous));
        self.focus_cursor();
        Ok(())
    }

    /// `ts:smart_shrink`: undoes the last `ts:smart_expand`. It works only while the
    /// selection is still the one that expansion produced.
    fn smart_shrink(&mut self) -> Result<(), String> {
        let current = self.buffer().selections().to_vec();
        match self.expand_stack.last() {
            Some((expanded, _)) if *expanded == current => {}
            _ => {
                self.expand_stack.clear();
                return Err("Nothing to shrink".into());
            }
        }
        let Some((_, previous)) = self.expand_stack.pop() else {
            return Err("Nothing to shrink".into());
        };
        self.buffer_mut().set_selections(previous);
        self.focus_cursor();
        Ok(())
    }

    /// `edit:select_line`: selects the cursor line, or grows a whole-line selection by one.
    fn select_line(&mut self) -> Result<(), String> {
        self.buffer_mut().select_lines();
        self.focus_cursor();
        Ok(())
    }
}

pub const COMMANDS: &[Def] = &[
    Def {
        id: "nav:jump_back",
        run: |app| app.traverse_history(false),
        ..PLAIN
    },
    Def {
        id: "nav:jump_forward",
        run: |app| app.traverse_history(true),
        ..PLAIN
    },
    Def {
        id: "nav:goto_line",
        label: Some("Go to Line…"),
        run: |app| {
            app.prompt(PromptKind::GotoLine);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "nav:goto_column",
        label: Some("Go to Column…"),
        run: |app| {
            app.prompt(PromptKind::GotoColumn);
            Ok(())
        },
        ..PLAIN
    },
    Def {
        id: "nav:window_top",
        label: Some("Cursor to Window Top"),
        run: |app| app.goto_window_row(WindowRow::Top),
        ..PLAIN
    },
    Def {
        id: "nav:window_center",
        label: Some("Cursor to Window Center"),
        run: |app| app.goto_window_row(WindowRow::Center),
        ..PLAIN
    },
    Def {
        id: "nav:window_bottom",
        label: Some("Cursor to Window Bottom"),
        run: |app| app.goto_window_row(WindowRow::Bottom),
        ..PLAIN
    },
    Def {
        id: "nav:open_under_cursor",
        label: Some("Open Path or URL Under Cursor"),
        run: |app| app.open_under_cursor(),
        ..PLAIN
    },
    Def {
        id: "nav:last_change",
        label: Some("Go to Last Change"),
        run: |app| app.goto_last_change(),
        ..PLAIN
    },
    Def {
        id: "nav:goto_palette",
        label: Some("Go to File or Buffer…"),
        run: |app| app.goto_palette(""),
        ..PLAIN
    },
    Def {
        id: "app:palette",
        label: Some("Command Palette"),
        run: |app| app.goto_palette(">"),
        ..PLAIN
    },
    Def {
        id: "nav:live_grep",
        label: Some("Live Grep"),
        run: |app| app.goto_palette("/"),
        ..PLAIN
    },
    Def {
        id: "ts:smart_expand",
        label: Some("Expand Syntax Selection"),
        run: |app| app.smart_expand(),
        ..PLAIN
    },
    Def {
        id: "ts:smart_shrink",
        label: Some("Shrink Syntax Selection"),
        run: |app| app.smart_shrink(),
        ..PLAIN
    },
    Def {
        id: "nav:matching_bracket",
        run: |app| app.goto_matching_bracket(),
        ..PLAIN
    },
    Def {
        id: "edit:select_line",
        run: |app| app.select_line(),
        input: Some(InputAction::Text(TextAction::SelectAll)),
        ..PLAIN
    },
];

/// Expands to the motion table: each motion as `nav:NAME` (moves the cursor) and
/// `edit:select_NAME` (extends the selection), and each paging motion the same way.
/// Entries keep this order, which is the order `commands::all` reports them in.
/// `$input` is what the command does in a one-line input. The selecting twin does the same
/// with the selection extended.
macro_rules! motion_table {
    (
        motions { $( $name:literal => $dir:expr, $input:expr ),* $(,)? }
        pages { $( $page:literal => ($down:expr, $half:expr), $rows:expr ),* $(,)? }
    ) => {
        &[
            $( Def { id: concat!("nav:", $name), run: |app| app.move_by($dir, false), input: Some($input), ..PLAIN }, )*
            $( Def { id: concat!("nav:", $page), run: |app| app.move_page($down, $half, false), input: Some($rows), ..PLAIN }, )*
            $( Def { id: concat!("edit:select_", $name), run: |app| app.move_by($dir, true), input: Some($input.selecting()), ..PLAIN }, )*
            $( Def { id: concat!("edit:select_", $page), run: |app| app.move_page($down, $half, true), input: Some($rows), ..PLAIN }, )*
        ]
    };
}

/// Cursor motions and their selecting twins. Registered right after `COMMANDS`.
pub const MOTIONS: &[Def] = motion_table! {
    motions {
        "left" => Direction::Left, InputAction::move_cursor(Motion::Left),
        "right" => Direction::Right, InputAction::move_cursor(Motion::Right),
        "up" => Direction::Up, InputAction::Rows(-1),
        "down" => Direction::Down, InputAction::Rows(1),
        "line_start" => Direction::LineStart, InputAction::move_cursor(Motion::LineStart),
        "smart_line_start" => Direction::SmartLineStart, InputAction::move_cursor(Motion::SmartStart),
        "line_end" => Direction::LineEnd, InputAction::move_cursor(Motion::LineEnd),
        "buffer_start" => Direction::Start, InputAction::move_cursor(Motion::LineStart),
        "buffer_end" => Direction::End, InputAction::move_cursor(Motion::LineEnd),
        "word_left" => Direction::WordLeft, InputAction::move_cursor(Motion::WordLeft),
        "word_right" => Direction::WordRight, InputAction::move_cursor(Motion::WordRight),
        "subword_left" => Direction::SubwordLeft, InputAction::move_cursor(Motion::SubwordLeft),
        "subword_right" => Direction::SubwordRight, InputAction::move_cursor(Motion::SubwordRight),
    }
    pages {
        "page_up" => (false, false), InputAction::Rows(-PAGE_ROWS),
        "page_down" => (true, false), InputAction::Rows(PAGE_ROWS),
        "half_page_up" => (false, true), InputAction::Rows(-HALF_PAGE_ROWS),
        "half_page_down" => (true, true), InputAction::Rows(HALF_PAGE_ROWS),
    }
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrink_returns_to_the_selection_before_the_last_expand() {
        let mut app = App::for_tests(Vec::new());
        app.paste("abc def");
        let before = vec![Selection::cursor(1)];
        let expanded = vec![Selection { anchor: 0, head: 3 }];
        app.buffer_mut().set_selections(expanded.clone());
        app.expand_stack.push((expanded, before.clone()));
        app.smart_shrink().unwrap();
        assert_eq!(app.buffer().selections(), &before[..]);
        // The stack is empty now, so a second shrink has nothing to undo.
        assert!(app.smart_shrink().is_err());
    }

    #[test]
    fn shrink_does_nothing_once_the_selection_has_moved_on() {
        let mut app = App::for_tests(Vec::new());
        app.paste("abc def");
        app.expand_stack.push((
            vec![Selection { anchor: 0, head: 3 }],
            vec![Selection::cursor(1)],
        ));
        app.buffer_mut().set_selections(vec![Selection::cursor(5)]);
        assert!(app.smart_shrink().is_err());
        assert_eq!(app.buffer().selections(), [Selection::cursor(5)]);
    }
}
