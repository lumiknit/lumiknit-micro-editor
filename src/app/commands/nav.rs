//! Cursor movement, selection, jumps, paging, and the palettes.

use crate::{
    app::App,
    buffer::{Direction, Selection},
    textutil::parse_location,
};
use ropey::Rope;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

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

    /// Moves the cursor to the next or previous change, wrapping at the ends. A change is
    /// what the gutter marks: the git diff, or else the diff against the saved text of a
    /// modified buffer.
    pub(super) fn goto_change(&mut self, forward: bool) -> Result<(), String> {
        let document = &self.documents[self.active_document()];
        let diff = document
            .git
            .diff()
            .or_else(|| {
                document
                    .buffer
                    .dirty()
                    .then(|| document.git.saved_diff())
                    .flatten()
            })
            .ok_or("No changes in this buffer")?;
        let starts: Vec<usize> = diff.change_starts().collect();
        if starts.is_empty() {
            return Err("No changes in this buffer".into());
        }
        let current = self
            .buffer()
            .text()
            .char_to_line(self.buffer().selections()[0].head);
        let target = if forward {
            starts.iter().copied().find(|&line| line > current)
        } else {
            starts.iter().copied().rev().find(|&line| line < current)
        }
        .unwrap_or(if forward {
            starts[0]
        } else {
            starts[starts.len() - 1]
        });
        let offset = self.buffer().text().line_to_char(target);
        let previous = self.location();
        self.set_cursor(offset);
        self.record_jump(previous);
        Ok(())
    }

    /// `nav:open_under_cursor`: opens the URL or the file path, with optional `:line:col`,
    /// that the selection or the text under the cursor names. Relative paths are taken from
    /// the buffer's folder.
    pub(super) fn open_under_cursor(&mut self) -> Result<(), String> {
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
    pub(super) fn goto_last_change(&mut self) -> Result<(), String> {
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
    pub(super) fn motion_wrap(&mut self) -> Option<usize> {
        let width = self.active_view().text_width;
        (self.panes.comparison.is_none() && self.config.settings.view.wrap && width > 0)
            .then_some(width)
    }

    /// Moves every cursor. Extending keeps the anchor. Jumps to the buffer start or end
    /// are recorded in the jump history.
    pub(super) fn move_by(&mut self, direction: Direction, extend: bool) -> Result<(), String> {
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
    pub(super) fn move_page(&mut self, down: bool, half: bool, extend: bool) -> Result<(), String> {
        let height = self.active_view().text_height.max(1);
        let lines = if half { (height / 2).max(1) } else { height };
        let wrap = self.motion_wrap();
        self.buffer_mut().move_pages(down, lines, extend, wrap);
        self.focus_cursor();
        Ok(())
    }

    /// `nav:matching_bracket`: moves to the bracket that pairs with the one at the cursor.
    pub(super) fn goto_matching_bracket(&mut self) -> Result<(), String> {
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
    pub(super) fn smart_expand(&mut self) -> Result<(), String> {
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
    pub(super) fn smart_shrink(&mut self) -> Result<(), String> {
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
    pub(super) fn select_line(&mut self) -> Result<(), String> {
        self.buffer_mut().select_lines();
        self.focus_cursor();
        Ok(())
    }
}

#[cfg(test)]
mod tests;
