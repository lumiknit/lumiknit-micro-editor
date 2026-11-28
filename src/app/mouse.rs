use super::{App, Hit, HitTarget};
use crate::{buffer::Selection, textutil::word_segment_at};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ropey::Rope;
use std::{
    ops::Range,
    time::{Duration, Instant},
};

pub(super) struct Click {
    cell: (u16, u16),
    position: usize,
    at: Instant,
    count: u8,
}

#[derive(Clone, Copy)]
enum SelectionUnit {
    Character,
    Word,
    Line,
}

impl SelectionUnit {
    fn range(self, text: &Rope, position: usize) -> Range<usize> {
        if matches!(self, Self::Character) {
            return position..position;
        }
        let line = text.char_to_line(position);
        let start = text.line_to_char(line);
        if matches!(self, Self::Line) {
            return start..text.line_to_char(line + 1);
        }
        let contents = text.line(line).to_string();
        let word = word_segment_at(contents.trim_end_matches(['\r', '\n']), position - start);
        start + word.start..start + word.end
    }
}

pub(super) struct MouseSelection {
    unit: SelectionUnit,
    start: usize,
    origin: Range<usize>,
}

impl MouseSelection {
    fn extend(&self, text: &Rope, position: usize) -> Selection {
        let target = self.unit.range(text, position);
        if target.start < self.origin.start {
            Selection {
                anchor: self.origin.end,
                head: target.start,
            }
        } else {
            Selection {
                anchor: self.origin.start,
                head: target.end,
            }
        }
    }
}

impl App {
    pub fn mouse(&mut self, event: MouseEvent, hit: Option<Hit>) {
        let left = event.kind == MouseEventKind::Down(MouseButton::Left);
        if self.completing()
            && (left
                || matches!(
                    event.kind,
                    MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                ))
            && !hit
                .as_ref()
                .is_some_and(|hit| matches!(hit.target, HitTarget::Popup(_)))
        {
            // A previewed candidate stays in the buffer.
            self.dismiss_completion();
            self.popup = None;
        }
        if self.popup.is_some() {
            if matches!(
                event.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            ) && hit
                .as_ref()
                .is_some_and(|hit| matches!(hit.target, HitTarget::Popup(_)))
            {
                self.scroll_popup(
                    event.kind == MouseEventKind::ScrollUp,
                    self.config.settings.ui.mouse.scroll_lines,
                );
                return;
            }
            if left {
                match hit.map(|hit| hit.target) {
                    Some(HitTarget::Popup(Some(index))) => self.popup_click(index),
                    Some(HitTarget::Popup(None)) => {}
                    _ => {
                        self.popup = None;
                        self.pending = None;
                        self.commands.clear();
                    }
                }
            }
            return;
        }
        if self.search.is_some() {
            if left && !matches!(hit.map(|hit| hit.target), Some(HitTarget::Search)) {
                self.commands.clear();
                self.search_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            }
            return;
        }
        if event.kind == MouseEventKind::Up(MouseButton::Left)
            && hit
                .as_ref()
                .is_none_or(|hit| hit.pane != self.active_pane())
        {
            self.drag = None;
        }
        let Some(Hit { pane, target }) = hit else {
            return;
        };
        if matches!(
            event.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        ) {
            self.click = None;
            self.drag = None;
            let lines = self.config.settings.ui.mouse.scroll_lines;
            if lines != 0 {
                self.buffer_mut().break_group();
                let down = event.kind == MouseEventKind::ScrollDown;
                if let Some(comparison) = &mut self.panes.comparison {
                    comparison.scroll(down, lines);
                } else {
                    let parts = self.pane_render(pane);
                    parts
                        .view
                        .scroll(parts.buffer, down, lines, parts.options.wrap);
                }
                self.clear_warnings();
            }
            return;
        }
        if left {
            self.focus_pane(pane);
        }
        if pane != self.active_pane() {
            return;
        }
        let position = match target {
            HitTarget::Status(item) if left => {
                self.click = None;
                self.drag = None;
                self.clear_warnings();
                if let Some(item) = item {
                    self.status_click(item);
                }
                return;
            }
            HitTarget::Editor(position) => position,
            _ => None,
        };
        let drag = match event.kind {
            MouseEventKind::Down(MouseButton::Left)
                if event
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && !event.modifiers.contains(KeyModifiers::SHIFT) =>
            {
                self.click = None;
                self.drag = None;
                if let Some(position) = position {
                    self.buffer_mut().add_cursor_at(position);
                    self.detach_cursor();
                    self.clear_warnings();
                }
                return;
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let previous = self.click.take();
                self.drag = position.map(|position| {
                    if event.modifiers.contains(KeyModifiers::SHIFT) {
                        let anchor = self.buffer().selections()[0].anchor;
                        return MouseSelection {
                            unit: SelectionUnit::Character,
                            start: position,
                            origin: anchor..anchor,
                        };
                    }
                    let cell = (event.column, event.row);
                    let at = Instant::now();
                    let count = previous
                        .filter(|click| {
                            click.cell == cell
                                && click.position == position
                                && at.duration_since(click.at) <= Duration::from_millis(500)
                        })
                        .map_or(1, |click| click.count + 1);
                    self.click = (count < 3).then_some(Click {
                        cell,
                        position,
                        at,
                        count,
                    });
                    let unit = match count {
                        2 => SelectionUnit::Word,
                        3 => SelectionUnit::Line,
                        _ => SelectionUnit::Character,
                    };
                    MouseSelection {
                        unit,
                        start: position,
                        origin: unit.range(self.buffer().text(), position),
                    }
                });
                self.drag.as_ref()
            }
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left) => {
                self.drag.as_ref()
            }
            _ => None,
        };
        if let (Some(drag), Some(position)) = (drag, position) {
            if position != drag.start {
                self.click = None;
            }
            let selection = drag.extend(self.buffer().text(), position);
            self.buffer_mut().set_selections(vec![selection]);
            self.detach_cursor();
            self.clear_warnings();
        }
        if event.kind == MouseEventKind::Up(MouseButton::Left) {
            self.drag = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Body, List, Popup};
    use crossterm::event::{KeyCode, KeyModifiers};

    #[test]
    fn clicking_completion_selects_then_accepts() {
        let mut app = App::for_tests(vec![]);
        app.paste("alpha\nalpine\nal\n");
        app.key(KeyEvent::new(KeyCode::Home, KeyModifiers::CONTROL));
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        app.key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        let before = app.buffer().text().to_string();
        assert!(matches!(
            &app.popup,
            Some(Popup::List(List { body: Body::Completion(list), .. })) if list.candidates.len() >= 2
        ));

        // Clicking a different item selects it and previews it in the buffer.
        app.popup_click(1);
        assert!(matches!(
            &app.popup,
            Some(Popup::List(List { body: Body::Completion(list), selected: 1, .. })) if list.armed
        ));
        assert_eq!(app.buffer().text().to_string(), "alpha\nalpine\nalpine\n");
        assert_ne!(before, app.buffer().text().to_string());

        // Clicking the already-selected item accepts it.
        app.popup_click(1);
        assert!(app.popup.is_none());
        assert_ne!(app.buffer().text().to_string(), before);
    }
}
