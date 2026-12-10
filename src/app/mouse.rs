use super::{App, Edge, Hit, HitTarget};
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

/// The selection that a shift+click extends: the one whose head is nearest the click. With
/// several cursors, the first one in position order is not necessarily the one in use.
fn active_selection(selections: &[Selection], position: usize) -> Selection {
    selections
        .iter()
        .copied()
        .min_by_key(|selection| selection.head.abs_diff(position))
        .unwrap_or(Selection::cursor(position))
}

/// A drag held on the edge of the text area. The view keeps scrolling while the pointer
/// stays there, one step per `AUTOSCROLL_INTERVAL`.
pub(super) struct DragScroll {
    edge: Edge,
    cell: (u16, u16),
    due: Instant,
    /// When the pointer first reached the edge. The step grows the longer it stays there.
    started: Instant,
    /// The view moved, so the selection must follow the cell after the next draw.
    pending: bool,
}

const AUTOSCROLL_INTERVAL: Duration = Duration::from_millis(50);

/// Lines or columns moved per autoscroll step: one at first, one more every 200 ms, up to 8.
fn autoscroll_step(held: Duration) -> usize {
    (1 + held.as_millis() as usize / 200).min(8)
}

impl App {
    /// Scrolls the rows of `pane`. A comparison moves through its shared alignment.
    fn scroll_rows(&mut self, pane: usize, down: bool, rows: usize) {
        if let Some(comparison) = &mut self.panes.comparison {
            comparison.scroll(down, rows);
            return;
        }
        let parts = self.pane_render(pane);
        parts
            .view
            .scroll(parts.buffer, down, rows, parts.options.wrap);
    }

    /// Scrolls the text sideways by `columns`. A comparison moves both sides, since they
    /// never wrap. A normal pane moves only when wrap is off.
    fn scroll_sideways(&mut self, pane: usize, right: bool, columns: usize) {
        if self.panes.comparison.is_some() {
            for side in 0..2 {
                self.pane_render(side).view.scroll_columns(right, columns);
            }
        } else {
            let parts = self.pane_render(pane);
            if !parts.options.wrap {
                parts.view.scroll_columns(right, columns);
            }
        }
    }

    /// Whether a drag started in the editor and has not been released yet.
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// When the held drag should scroll next, if it should.
    pub fn drag_autoscroll_due(&self) -> Option<Instant> {
        self.drag_scroll
            .as_ref()
            .filter(|_| self.drag.is_some())
            .map(|scroll| scroll.due)
    }

    /// Scrolls one step if the held drag is due. Returns whether the screen needs a redraw.
    pub fn drag_autoscroll_tick(&mut self, now: Instant) -> bool {
        if self.drag.is_none() {
            self.drag_scroll = None;
            return false;
        }
        let Some(scroll) = self.drag_scroll.as_mut() else {
            return false;
        };
        if scroll.due > now {
            return false;
        }
        scroll.due = now + AUTOSCROLL_INTERVAL;
        scroll.pending = true;
        let Edge { dx, dy } = scroll.edge;
        let step = autoscroll_step(now.duration_since(scroll.started));
        let pane = self.active_pane();
        if dy != 0 {
            self.scroll_rows(pane, dy > 0, step);
        }
        if dx != 0 {
            self.scroll_sideways(pane, dx > 0, step);
        }
        true
    }

    /// After a draw that followed an autoscroll step, extends the held selection to the cell
    /// the pointer is on, which now shows different text. `hit_at` looks up that cell.
    pub fn drag_autoscroll_settle(&mut self, hit_at: impl FnOnce(u16, u16) -> Option<Hit>) {
        let Some(scroll) = self.drag_scroll.as_mut() else {
            return;
        };
        if !std::mem::take(&mut scroll.pending) {
            return;
        }
        let (column, row) = scroll.cell;
        let Some(Hit {
            pane,
            target: HitTarget::Editor(Some(position)),
            ..
        }) = hit_at(column, row)
        else {
            return;
        };
        if pane == self.active_pane() {
            self.extend_drag(position);
        }
    }

    /// Moves the selection's head to `position` along the held drag.
    fn extend_drag(&mut self, position: usize) {
        let Some(drag) = self.drag.as_ref() else {
            return;
        };
        let selection = drag.extend(self.buffer().text(), position);
        self.buffer_mut().set_selections(vec![selection]);
        self.detach_cursor();
        self.clear_warnings();
    }

    pub fn mouse(&mut self, event: MouseEvent, hit: Option<Hit>) {
        let left = event.kind == MouseEventKind::Down(MouseButton::Left);
        let scroll = matches!(
            event.kind,
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
        );
        let on_popup = hit
            .as_ref()
            .is_some_and(|hit| matches!(hit.target, HitTarget::Popup(_)));
        if self.completing() && (left || scroll) && !on_popup {
            // A previewed candidate stays in the buffer.
            self.dismiss_completion();
            self.popup = None;
        }
        if self.popup.is_some() {
            if scroll && on_popup {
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
        let Some(Hit { pane, target, edge }) = hit else {
            return;
        };
        // Horizontal wheel events, and Shift with the vertical wheel, scroll sideways.
        let shift = event.modifiers.contains(KeyModifiers::SHIFT);
        let sideways = matches!(
            event.kind,
            MouseEventKind::ScrollLeft | MouseEventKind::ScrollRight
        ) || (scroll && shift);
        if scroll || sideways {
            self.click = None;
            self.drag = None;
            let lines = self.config.settings.ui.mouse.scroll_lines;
            if lines != 0 {
                self.buffer_mut().break_group();
                if sideways {
                    let right = matches!(
                        event.kind,
                        MouseEventKind::ScrollRight | MouseEventKind::ScrollDown
                    );
                    self.scroll_sideways(pane, right, lines);
                } else {
                    self.scroll_rows(pane, event.kind == MouseEventKind::ScrollDown, lines);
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
                        let anchor = active_selection(self.buffer().selections(), position).anchor;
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
        // Only a drag held on an edge scrolls; any other mouse event stops it. A move that
        // stays on the edge keeps the timing, so the step does not restart at every event.
        let held = self.drag_scroll.take();
        self.drag_scroll = match event.kind {
            MouseEventKind::Drag(MouseButton::Left)
                if self.drag.is_some() && edge != Edge::default() =>
            {
                let cell = (event.column, event.row);
                Some(match held {
                    Some(scroll) => DragScroll {
                        edge,
                        cell,
                        ..scroll
                    },
                    None => {
                        let now = Instant::now();
                        DragScroll {
                            edge,
                            cell,
                            due: now,
                            started: now,
                            pending: false,
                        }
                    }
                })
            }
            _ => None,
        };
        if event.kind == MouseEventKind::Up(MouseButton::Left) {
            self.drag = None;
        }
    }
}

#[cfg(test)]
mod tests;
