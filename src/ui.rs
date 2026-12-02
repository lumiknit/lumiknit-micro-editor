mod editor;
mod popup;
pub(crate) mod screen;
mod status;

use crate::popup::render::{Overlay, search_overlay};
use crate::{
    app::{App, Hit, HitTarget},
    layout::{Viewport, VisibleRow},
    pane::Split,
    search::Search,
    theme::Theme,
};
use crossterm::{
    QueueableCommand,
    cursor::{Hide, MoveTo, Show},
    style::{Attribute, SetAttribute},
    terminal::{self, Clear, ClearType},
};
use editor::{CachedRow, EditorRows, Geometry};
use popup::build_popup;
use screen::{Row, Style};
use status::{StatusHits, status_row};
use std::{
    io::{self, Write},
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::OnceLock,
    time::{Duration, Instant},
};

/// Smallest terminal that still gets a pane layout; smaller sizes show a notice.
const MIN_WIDTH: u16 = 4;
const MIN_HEIGHT: u16 = 1;

#[derive(Clone, Copy)]
pub(crate) struct ScrollPosition {
    pub(crate) start: usize,
    pub(crate) visible: usize,
    pub(crate) total: usize,
}

impl ScrollPosition {
    fn thumb(self, height: usize) -> Range<usize> {
        if height == 0 || self.total == 0 {
            return 0..0;
        }
        let size = (height * self.visible / self.total).clamp(1, height);
        let remaining = self.total.saturating_sub(self.visible);
        let start = ((height - size) * self.start.min(remaining))
            .checked_div(remaining)
            .unwrap_or(0);
        start..start + size
    }

    fn deadline(self, old: Self, until: Option<Instant>, now: Instant) -> Option<Instant> {
        if self.start != old.start && self.total == old.total {
            Some(now + Duration::from_millis(500))
        } else {
            until.filter(|until| *until > now)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rect {
    pub(crate) x: u16,
    pub(crate) y: u16,
    pub(crate) width: u16,
    pub(crate) height: u16,
}

impl Rect {
    fn contains(self, x: u16, y: u16) -> bool {
        (self.x..self.x + self.width).contains(&x) && (self.y..self.y + self.height).contains(&y)
    }

    fn columns(self) -> Range<usize> {
        usize::from(self.x)..usize::from(self.x + self.width)
    }

    fn rows(self) -> Range<u16> {
        self.y..self.y + self.height
    }
}

#[derive(PartialEq, Eq)]
struct ScreenLayout {
    size: (u16, u16),
    panes: [Option<Rect>; 2],
    divider: Option<(Rect, &'static str)>,
}

impl ScreenLayout {
    fn new(width: u16, height: u16, split: Option<Split>, active: usize) -> Self {
        let screen = Rect {
            x: 0,
            y: 0,
            width,
            height,
        };
        let (panes, divider) = match split {
            Some(Split::SideBySide) if width >= 3 => {
                let half = (width - 1) / 2;
                let first = Rect {
                    width: half,
                    ..screen
                };
                let second = Rect {
                    x: half + 1,
                    width: width - half - 1,
                    ..screen
                };
                let divider = Rect {
                    x: half,
                    width: 1,
                    ..screen
                };
                ([Some(first), Some(second)], Some((divider, "│")))
            }
            Some(Split::Stacked) if height >= 5 => {
                let half = (height - 1) / 2;
                let first = Rect {
                    height: half,
                    ..screen
                };
                let second = Rect {
                    y: half + 1,
                    height: height - half - 1,
                    ..screen
                };
                let divider = Rect {
                    y: half,
                    height: 1,
                    ..screen
                };
                ([Some(first), Some(second)], Some((divider, "─")))
            }
            _ => {
                let mut panes = [None; 2];
                panes[active] = Some(screen);
                (panes, None)
            }
        };
        Self {
            size: (width, height),
            panes,
            divider,
        }
    }
}

/// The row shown below the last line of the buffer: a `~` in the leftmost gutter column, or
/// in the first text column when the gutter has no columns. The rest of the row is blank.
fn past_end_row(geometry: Geometry, width: usize, theme: &Theme) -> Row {
    let gutter = geometry.diagnostic_gutter || geometry.diff_gutter || geometry.number_width != 0;
    let column = if gutter {
        0
    } else {
        usize::from(geometry.markers)
    };
    let style = theme.style_or("ui.gutter.eof", Style::Dim);
    let mut row = Row::default();
    if column < width {
        row.spaces(column, Style::Plain);
        row.push("~", 1, style);
    }
    row.spaces(width.saturating_sub(row.cells), Style::Plain);
    row
}

struct PaneFrame {
    rect: Rect,
    viewport: Viewport,
    geometry: Geometry,
    body: Vec<Option<CachedRow>>,
    /// The rows below the end of the buffer. `None` for aligned compare panes, whose gaps
    /// stay blank.
    past_end: Option<Row>,
    blank: Rc<Row>,
    status: Row,
    status_hits: StatusHits,
    cursor: Option<(u16, u16)>,
    document_id: usize,
    scroll: Option<ScrollPosition>,
    scroll_until: Option<Instant>,
    scroll_rows: Vec<(usize, Row)>,
}

impl PaneFrame {
    fn build(
        app: &mut App,
        pane: usize,
        rect: Rect,
        search_rows: usize,
        previous: Option<&Self>,
        now: Instant,
        cwd: Option<&Path>,
    ) -> Self {
        let height = rect.height.saturating_sub(1);
        let cursor_in = app.cursor_in().max(search_rows);
        let diagnostics = app.pane_diagnostics(pane);
        let mut parts = app.pane_render(pane);
        let buffer = parts.buffer;
        let head = parts
            .search
            .and_then(Search::focus)
            .unwrap_or(parts.selections[0].head);
        let current_line = buffer.text().char_to_line(head);
        let color_selection = (
            parts.selections.len(),
            parts
                .selections
                .iter()
                .any(|selection| selection.head != selection.anchor),
        );
        let width = usize::from(rect.width);
        let size = (width, usize::from(height));
        let options = parts.options;
        let viewport = if let Some((alignment, top)) = parts.aligned {
            Viewport::build_aligned(
                buffer,
                parts.view,
                size,
                options,
                head,
                (alignment, top, pane),
            )
        } else {
            Viewport::build(
                buffer,
                parts.view,
                size.0,
                size.1,
                options,
                cursor_in,
                Some(head),
            )
        };
        let geometry = Geometry::new(&viewport, width);
        let past_end = parts
            .aligned
            .is_none()
            .then(|| past_end_row(geometry, width, parts.theme));
        let highlights = parts.syntax.take().and_then(|syntax| {
            let first = viewport.rows.first()?.index.line;
            let last = viewport.rows.last()?.index.line;
            syntax.highlights(buffer.text(), first..last + 1)
        });
        let painter = EditorRows::new(
            &parts,
            current_line,
            highlights.as_deref().unwrap_or_default(),
            diagnostics.as_deref(),
        );
        let reusable = previous.filter(|previous| previous.geometry == geometry);
        let mut body: Vec<_> = (0..height).map(|_| None).collect();
        for visual in &viewport.rows {
            let previous = reusable.and_then(|previous| previous.find_cached(visual));
            body[visual.screen_row] = Some(painter.row(visual, geometry, previous));
        }
        let blank = previous
            .filter(|previous| previous.rect.width == rect.width)
            .map_or_else(
                || {
                    let mut blank = Row::default();
                    blank.spaces(width, Style::Plain);
                    Rc::new(blank)
                },
                |previous| previous.blank.clone(),
            );
        let cursor = viewport
            .cursor
            .map(|(x, y)| (rect.x + x as u16, rect.y + y as u16));
        let column = buffer.cell_column(head);
        let document_id = parts.document_id;
        let scroll = if let Some((alignment, top)) = parts.aligned {
            Some(ScrollPosition {
                start: top,
                visible: usize::from(height),
                total: alignment.len,
            })
        } else {
            viewport
                .rows
                .first()
                .zip(viewport.rows.last())
                .map(|(first, last)| {
                    // Subdivide logical lines without laying out off-screen lines.
                    const LINE: usize = 1024;
                    let start = first.index.line * LINE
                        + first.index.segment * LINE / first.line.segments.len();
                    let end = last.index.line * LINE
                        + (last.index.segment + 1) * LINE / last.line.segments.len();
                    ScrollPosition {
                        start,
                        visible: end.saturating_sub(start),
                        total: buffer.text().len_lines() * LINE,
                    }
                })
        }
        .filter(|scroll| scroll.visible != 0 && scroll.visible < scroll.total);
        let scroll_until = scroll.and_then(|scroll| {
            let previous =
                previous.filter(|old| old.document_id == document_id && old.rect == rect)?;
            scroll.deadline(previous.scroll?, previous.scroll_until, now)
        });
        let scroll_rows = if let Some(scroll) = scroll.filter(|_| scroll_until.is_some()) {
            scroll
                .thumb(usize::from(height))
                .map(|index| {
                    let row = body[index].as_ref().map_or_else(
                        || past_end.as_ref().unwrap_or(blank.as_ref()),
                        |row| row.paint.as_ref(),
                    );
                    (index, row.with_scroll_thumb())
                })
                .collect()
        } else {
            Vec::new()
        };
        let (status, status_hits) = status_row(
            app,
            pane,
            (current_line, column),
            color_selection,
            width,
            cwd,
        );
        Self {
            rect,
            viewport,
            geometry,
            body,
            past_end,
            blank,
            status,
            status_hits,
            cursor,
            document_id,
            scroll,
            scroll_until,
            scroll_rows,
        }
    }

    fn find_cached(&self, visual: &VisibleRow) -> Option<&CachedRow> {
        if let Some(row) = self.body.get(visual.screen_row).and_then(Option::as_ref)
            && row.same_layout(visual)
        {
            return Some(row);
        }
        let index = self
            .viewport
            .rows
            .binary_search_by_key(&visual.index, |row| row.index)
            .ok()?;
        self.body[self.viewport.rows[index].screen_row].as_ref()
    }

    fn row(&self, y: u16) -> &Row {
        let row = usize::from(y - self.rect.y);
        if let Some((first, _)) = self.scroll_rows.first()
            && let Some((_, paint)) = row
                .checked_sub(*first)
                .and_then(|index| self.scroll_rows.get(index))
        {
            return paint;
        }
        if row + 1 == usize::from(self.rect.height) {
            &self.status
        } else {
            self.body[row].as_ref().map_or_else(
                || {
                    self.past_end
                        .as_ref()
                        .unwrap_or_else(|| self.blank.as_ref())
                },
                |cached| &cached.paint,
            )
        }
    }

    fn target(&self, x: u16, y: u16) -> HitTarget {
        let x = usize::from(x - self.rect.x);
        let y = usize::from(y - self.rect.y);
        if y + 1 == usize::from(self.rect.height) {
            HitTarget::Status(
                self.status_hits
                    .iter()
                    .find(|(range, _)| range.contains(&x))
                    .map(|(_, item)| *item),
            )
        } else {
            HitTarget::Editor(self.viewport.position_at(x, y))
        }
    }
}

#[derive(Clone, Copy)]
enum OverlayInput {
    Popup,
    Search,
}

struct Frame {
    layout: ScreenLayout,
    panes: [Option<PaneFrame>; 2],
    popup: Option<Overlay>,
    active: usize,
    cursor: Option<(u16, u16)>,
    popup_scroll_until: Option<Instant>,
    overlay_input: Option<OverlayInput>,
}

impl Frame {
    fn build(app: &mut App, width: u16, height: u16, previous: Option<&Self>) -> Self {
        let active = app.active_pane();
        let now = Instant::now();
        let layout = ScreenLayout::new(width, height, app.split(), active);
        // `ScreenLayout::new` always fills the active pane's slot, so this cannot be None.
        let active_rect = layout.panes[active].unwrap();
        // Overlays sit above the status line in the active pane.
        let editor = Rect {
            height: active_rect.height.saturating_sub(1),
            ..active_rect
        };
        let search = app
            .search
            .as_ref()
            .and_then(|search| search_overlay(editor, app.theme(), search));
        let search_rows = search.as_ref().map_or(0, |overlay| overlay.rows.len());
        app.prepare_comparison(usize::from(editor.height));
        let panes = std::array::from_fn(|pane| {
            let rect = layout.panes[pane]?;
            let old = previous.and_then(|previous| previous.panes[pane].as_ref());
            Some(PaneFrame::build(
                app,
                pane,
                rect,
                if pane == active { search_rows } else { 0 },
                old,
                now,
                process_dir(),
            ))
        });
        // The same slot as `active_rect` above, so it is built too.
        let active_pane = panes[active].as_ref().unwrap();
        let has_search_box = search.is_some();
        let mut popup = search.or_else(|| {
            app.popup.as_ref().and_then(|popup| {
                let finder = matches!(popup, crate::app::Popup::List(list) if list.is_finder());
                build_popup(
                    if finder {
                        Rect {
                            x: 0,
                            y: 0,
                            width,
                            height: height.saturating_sub(1),
                        }
                    } else {
                        editor
                    },
                    app,
                    popup,
                    active_pane.cursor,
                )
            })
        });
        let overlay_input = popup.as_ref().map(|_| {
            if has_search_box {
                OverlayInput::Search
            } else {
                OverlayInput::Popup
            }
        });
        if popup.is_none() && app.popup.is_none() {
            let diagnostic = app.search.is_none()
                && app.diagnostic_options().popup
                && active_pane.cursor.is_some();
            popup = popup::corner_overlay(editor, app, active, diagnostic);
        }
        let popup_scroll_until = (|| {
            let popup = popup.as_mut()?;
            let (scroll, track) = popup.scroll.as_ref()?;
            let previous = previous.filter(|old| old.active == active)?;
            let old = previous.popup.as_ref()?;
            let (old_scroll, old_track) = old.scroll.as_ref()?;
            if popup.rect != old.rect || track != old_track {
                return None;
            }
            let until = scroll.deadline(*old_scroll, previous.popup_scroll_until, now)?;
            for row in scroll.thumb(track.len()) {
                let paint = &mut popup.rows[track.start + row].paint;
                *paint = paint.with_scroll_thumb();
            }
            Some(until)
        })();
        let cursor = if app.search.is_some() || (app.popup.is_some() && !app.completing()) {
            popup.as_ref().and_then(|popup| popup.cursor)
        } else {
            active_pane.cursor
        };
        Self {
            layout,
            panes,
            popup,
            active,
            cursor,
            popup_scroll_until,
            overlay_input,
        }
    }

    fn hit_at(&self, x: u16, y: u16) -> Option<Hit> {
        if let Some(input) = self.overlay_input
            && let Some(popup) = &self.popup
            && popup.rect.contains(x, y)
        {
            return Some(Hit {
                pane: self.active,
                target: match input {
                    OverlayInput::Search => HitTarget::Search,
                    OverlayInput::Popup => HitTarget::Popup(
                        popup
                            .menu_width
                            .is_none_or(|width| x - popup.rect.x < width)
                            .then(|| popup.rows[usize::from(y - popup.rect.y)].menu_index)
                            .flatten(),
                    ),
                },
            });
        }
        self.panes.iter().enumerate().find_map(|(pane, frame)| {
            let frame = frame.as_ref()?;
            frame.rect.contains(x, y).then(|| Hit {
                pane,
                target: frame.target(x, y),
            })
        })
    }
}

#[derive(Default)]
pub struct Renderer {
    previous: Option<Frame>,
}

impl Renderer {
    pub fn scroll_expiry(&self) -> Option<Instant> {
        let frame = self.previous.as_ref()?;
        frame
            .panes
            .iter()
            .flatten()
            .filter_map(|pane| pane.scroll_until)
            .chain(frame.popup_scroll_until)
            .min()
    }
    pub fn hit_at(&self, column: u16, row: u16) -> Option<Hit> {
        self.previous.as_ref()?.hit_at(column, row)
    }

    pub fn draw(&mut self, out: &mut impl Write, app: &mut App) -> io::Result<()> {
        let (width, height) = terminal::size()?;
        if width < MIN_WIDTH || height < MIN_HEIGHT {
            return self.draw_too_small(out, width, height);
        }
        let frame = Frame::build(app, width, height, self.previous.as_ref());
        let force = std::mem::take(&mut app.redraw);
        self.present(out, frame, force)
    }

    /// Shows a short notice instead of panes when the terminal cannot hold a layout.
    /// The next normal draw starts from a blank screen.
    fn draw_too_small(&mut self, out: &mut impl Write, width: u16, height: u16) -> io::Result<()> {
        self.previous = None;
        out.queue(Hide)?
            .queue(SetAttribute(Attribute::Reset))?
            .queue(Clear(ClearType::All))?;
        if width > 0 && height > 0 {
            let message: String = "too small".chars().take(usize::from(width)).collect();
            out.queue(MoveTo(0, 0))?;
            write!(out, "{message}")?;
        }
        out.flush()
    }

    fn present(&mut self, out: &mut impl Write, frame: Frame, force: bool) -> io::Result<()> {
        let previous = self
            .previous
            .as_ref()
            .filter(|old| !force && old.layout == frame.layout);
        let mut wrote = previous.is_none();
        if wrote {
            out.queue(Hide)?
                .queue(SetAttribute(Attribute::Reset))?
                .queue(Clear(ClearType::All))?;
            if let Some((divider, glyph)) = frame.layout.divider {
                let width = usize::from(divider.width);
                let row = divider_row(glyph, width);
                for y in divider.rows() {
                    row.write(out, divider.x, y, 0..width)?;
                }
            }
        }
        let mut touched_popup =
            vec![false; frame.popup.as_ref().map_or(0, |popup| popup.rows.len())];
        let old_popup = previous.and_then(|previous| previous.popup.as_ref());
        if let Some((divider, glyph)) = frame.layout.divider
            && let Some(old) = old_popup
        {
            let columns = divider.columns();
            let row = divider_row(glyph, usize::from(divider.width));
            for y in divider.rows() {
                if let Some(restore) =
                    overlay_cover(Some(old), y).and_then(|cover| intersection(&cover, &columns))
                {
                    let new = overlay_cover(frame.popup.as_ref(), y);
                    let left = new
                        .as_ref()
                        .map_or(restore.end, |cover| cover.start.min(restore.end));
                    let right = new
                        .as_ref()
                        .map_or(restore.end, |cover| cover.end.max(restore.start));
                    for range in [restore.start..left, right..restore.end] {
                        if !range.is_empty() {
                            row.write(
                                out,
                                divider.x,
                                y,
                                range.start - columns.start..range.end - columns.start,
                            )?;
                            wrote = true;
                        }
                    }
                }
            }
        }
        for (index, pane) in frame.panes.iter().enumerate() {
            let Some(pane) = pane else { continue };
            let old_pane = previous.and_then(|old| old.panes[index].as_ref());
            let columns = pane.rect.columns();
            for y in pane.rect.rows() {
                let row = pane.row(y);
                let mut damage = old_pane.map_or(0..row.cells, |old| {
                    let old = old.row(y);
                    if std::ptr::eq(row, old) || row == old {
                        0..0
                    } else {
                        row.damage(old)
                    }
                });
                let new_cover = overlay_cover(frame.popup.as_ref(), y);
                if let Some(old_cover) = overlay_cover(old_popup, y)
                    && Some(&old_cover) != new_cover.as_ref()
                    && let Some(restore) = intersection(&old_cover, &columns)
                {
                    let restore = restore.start - columns.start..restore.end - columns.start;
                    damage = if damage.is_empty() {
                        restore
                    } else {
                        damage.start.min(restore.start)..damage.end.max(restore.end)
                    };
                }
                if damage.is_empty() {
                    continue;
                }
                let written = row.write(out, pane.rect.x, y, damage)?;
                wrote |= !written.is_empty();
                if let Some(cover) = new_cover
                    && intersection(
                        &(written.start + columns.start..written.end + columns.start),
                        &cover,
                    )
                    .is_some()
                    && let Some(popup) = &frame.popup
                {
                    touched_popup[usize::from(y - popup.rect.y)] = true;
                }
            }
        }
        if let Some(popup) = &frame.popup {
            for (index, y) in popup.rect.rows().enumerate() {
                let row = &popup.rows[index].paint;
                let old = old_popup
                    .filter(|old| {
                        old.rect.columns() == popup.rect.columns() && old.rect.rows().contains(&y)
                    })
                    .map(|old| &old.rows[usize::from(y - old.rect.y)].paint);
                let damage = match old {
                    Some(old) if !touched_popup[index] => {
                        if row == old {
                            0..0
                        } else {
                            row.damage(old)
                        }
                    }
                    _ => 0..row.cells,
                };
                wrote |= !row.write(out, popup.rect.x, y, damage)?.is_empty();
            }
        }
        let old_cursor = previous.and_then(|last| last.cursor);
        if frame.cursor != old_cursor || (wrote && frame.cursor.is_some()) {
            if let Some((x, y)) = frame.cursor {
                out.queue(MoveTo(x, y))?;
                if old_cursor.is_none() {
                    out.queue(Show)?;
                }
            } else {
                out.queue(Hide)?;
            }
            wrote = true;
        }
        if wrote {
            out.flush()?;
        }
        self.previous = Some(frame);
        Ok(())
    }
}

/// The process directory. The editor never changes it (shells get their own cwd), so it is
/// read once instead of on every frame.
fn process_dir() -> Option<&'static Path> {
    static CWD: OnceLock<Option<PathBuf>> = OnceLock::new();
    CWD.get_or_init(|| std::env::current_dir().ok()).as_deref()
}

/// A divider line of `width` cells filled with `glyph`, drawn dim.
fn divider_row(glyph: &str, width: usize) -> Row {
    let mut row = Row::default();
    row.push(&glyph.repeat(width), width, Style::Dim);
    row
}

fn overlay_cover(overlay: Option<&Overlay>, y: u16) -> Option<Range<usize>> {
    let rect = overlay?.rect;
    rect.rows().contains(&y).then(|| rect.columns())
}

fn intersection(left: &Range<usize>, right: &Range<usize>) -> Option<Range<usize>> {
    let range = left.start.max(right.start)..left.end.min(right.end);
    (!range.is_empty()).then_some(range)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::{List, Popup},
        config::StatusItem,
    };
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };

    fn key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) {
        app.key(KeyEvent::new(code, modifiers));
    }

    /// A `ctrl+t` window command: split, focus, close, and the rest.
    #[test]
    fn spaces_and_tabs_show_as_marks_only_inside_selections() {
        let mut app = App::for_tests(vec![]);
        app.paste("a b\tc");
        key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
        let row_text = |app: &mut App| {
            let frame = Frame::build(app, 40, 5, None);
            let pane = frame.panes[0].as_ref().unwrap();
            pane.body[pane.viewport.rows[0].screen_row]
                .as_ref()
                .unwrap()
                .paint
                .plain_text()
        };
        assert!(row_text(&mut app).contains("a·b→c"));
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        let plain = row_text(&mut app);
        assert!(plain.contains("a b") && !plain.contains('·') && !plain.contains('→'));
    }

    /// The finder's bottom border shows whether hidden files are listed, and ctrl+. flips it.
    #[test]
    fn finder_footer_shows_the_hidden_toggle_state() {
        let mut app = App::for_tests(vec![]);
        key(&mut app, KeyCode::Char('p'), KeyModifiers::CONTROL);
        let footer = |app: &mut App| {
            let frame = Frame::build(app, 80, 20, None);
            let overlay = frame.popup.unwrap();
            let texts: Vec<String> = overlay
                .rows
                .iter()
                .map(|row| row.paint.plain_text())
                .collect();
            texts.into_iter().last().unwrap_or_default()
        };
        assert!(footer(&mut app).contains("hidden: off · ctrl+."));
        key(&mut app, KeyCode::Char('.'), KeyModifiers::CONTROL);
        assert!(footer(&mut app).contains("hidden: on · ctrl+."));
    }

    /// Waits for the background diffs to finish, so the next frame shows their result.
    fn settle_git(app: &mut App) {
        for _ in 0..500 {
            app.poll_git();
            if !app.git_active() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("background diff did not finish");
    }

    fn pane_key(app: &mut App, ch: char) {
        key(app, KeyCode::Char('t'), KeyModifiers::CONTROL);
        key(app, KeyCode::Char(ch), KeyModifiers::NONE);
    }

    #[test]
    fn completion_stays_next_to_cursor_and_move_keys_select_candidates() {
        let mut app = App::for_tests(vec![]);
        app.paste("alpha\nalpine\nal\n");
        key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        key(&mut app, KeyCode::End, KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('p'), KeyModifiers::NONE);
        let frame = Frame::build(&mut app, 80, 10, None);
        let cursor = frame.cursor.unwrap();
        let popup = frame.popup.unwrap();
        assert_eq!((popup.rect.x, popup.rect.y), (cursor.0, cursor.1 + 1));
        // `[autocomplete] border = true` (default) adds frame edges as the first and last rows.
        let last = popup.rows.len() - 1;
        assert!(
            popup
                .rows
                .iter()
                .enumerate()
                .all(|(index, row)| { row.menu_index.is_some() || index == 0 || index == last })
        );
        assert!(
            popup.rows[1..last]
                .iter()
                .all(|row| row.menu_index.is_some())
        );

        let frame = Frame::build(&mut app, 80, 5, None);
        let cursor = frame.cursor.unwrap();
        let popup = frame.popup.unwrap();
        assert_eq!(popup.rect.y + popup.rect.height, cursor.1);
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.buffer().text().line(2), "alpine\n");
    }

    #[test]
    fn notices_and_the_cursor_diagnostic_stack_at_the_top_right() {
        // A named buffer is eligible for diagnostics.
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("diag.rs");
        std::fs::write(&file, "alpha\nbeta\n").unwrap();
        let mut app = App::for_tests(vec![file]);
        key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
        app.set_diagnostics_for_tests(vec![crate::lsp::Diagnostic {
            range: 0..5,
            severity: crate::lsp::Severity::Error,
            message: "mismatched types, expected a string literal in this expression".into(),
        }]);
        // Ctrl+G then Tab is an unknown key sequence, which leaves a notice.
        key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        let frame = Frame::build(&mut app, 80, 12, None);
        let overlay = frame.popup.unwrap();
        // Both blocks sit at the right edge, and the notice is above the diagnostic.
        assert_eq!(
            (overlay.rect.x + overlay.rect.width, overlay.rect.y),
            (80, 0)
        );
        let texts: Vec<String> = overlay
            .rows
            .iter()
            .map(|row| row.paint.plain_text())
            .collect();
        let notice = texts
            .iter()
            .position(|text| text.contains("Unknown key sequence"));
        let diagnostic = texts.iter().position(|text| text.contains("mismatched"));
        assert!(matches!((notice, diagnostic), (Some(n), Some(d)) if n < d));
        // Each row spans the full box, so the blocks are right-aligned in it.
        let width = usize::from(overlay.rect.width);
        assert!(texts.iter().all(|text| text.chars().count() == width));
        assert!(texts[diagnostic.unwrap()].starts_with(' '));
    }

    #[test]
    fn undefined_followup_is_consumed_and_shows_a_non_modal_notice() {
        let mut app = App::for_tests(vec![]);
        app.paste("text");
        key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
        assert!(matches!(&app.popup, Some(Popup::Keys(keys)) if keys.title.ends_with("⌃G")));
        key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(app.buffer().text().to_string(), "text");
        assert!(app.popup.is_none());
        assert_eq!(
            app.notices().back().map(|notice| notice.text.as_str()),
            Some("Unknown key sequence · ⌃G Tab")
        );
        let frame = Frame::build(&mut app, 80, 12, None);
        let notice = frame.popup.as_ref().unwrap();
        assert_eq!(notice.rect.y, 0);
        assert_eq!(notice.rect.x + notice.rect.width, 80);
        assert!(frame.overlay_input.is_none());
        key(&mut app, KeyCode::Char('!'), KeyModifiers::NONE);
        assert_eq!(app.buffer().text().to_string(), "text!");
    }

    #[test]
    fn prefix_esc_cancels_silently_and_backspace_is_an_unknown_key() {
        let mut app = App::for_tests(vec![]);
        app.paste("text");
        key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.popup.is_none());
        assert!(app.notices().is_empty());
        assert_eq!(app.buffer().text().to_string(), "text");
        key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        assert_eq!(
            app.notices().back().map(|notice| notice.text.as_str()),
            Some("Unknown key sequence · ⌃G Backspace")
        );
    }

    #[test]
    fn goto_line_prompt_moves_to_the_typed_line() {
        let mut app = App::for_tests(vec![]);
        app.paste("one\ntwo\nthree\n");
        key(&mut app, KeyCode::Char('g'), KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Char('g'), KeyModifiers::NONE);
        assert!(matches!(&app.popup, Some(Popup::Prompt(_))));
        key(&mut app, KeyCode::Char('3'), KeyModifiers::NONE);
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(app.popup.is_none());
        let buffer = app.buffer();
        assert_eq!(buffer.text().char_to_line(buffer.selections()[0].head), 2);
    }

    #[test]
    fn find_navigates_matches_without_shifting_the_gutter() {
        let mut app = App::for_tests(vec![]);
        app.paste(&format!("match\n{}match", "line\n".repeat(10)));
        key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
        let initial = Frame::build(&mut app, 80, 11, None);
        let geometry = initial.panes[0].as_ref().unwrap().geometry;
        key(&mut app, KeyCode::Char('f'), KeyModifiers::CONTROL);
        app.paste("match");
        let searching = Frame::build(&mut app, 80, 11, Some(&initial));
        assert!(searching.panes[0].as_ref().unwrap().geometry == geometry);
        let initial_pane = initial.panes[0].as_ref().unwrap();
        let searching_pane = searching.panes[0].as_ref().unwrap();
        assert_eq!(initial_pane.body.len(), searching_pane.body.len());
        let overlay = searching.popup.as_ref().unwrap();
        assert_eq!(overlay.rect.x + overlay.rect.width, 80);
        assert_eq!(overlay.rect.y + overlay.rect.height, 10);
        assert_eq!(overlay.rows.len(), 3);
        assert!(overlay.rows[1].paint.plain_text().starts_with("│match"));
        assert!(overlay.rows[2].paint.plain_text().contains("Esc Done"));
        let (x, y) = overlay.cursor.unwrap();
        assert_eq!(searching.cursor, Some((x, y)));
        assert!(matches!(
            searching.hit_at(x, y).unwrap().target,
            HitTarget::Search
        ));
        assert!(matches!(
            searching.hit_at(0, y).unwrap().target,
            HitTarget::Editor(_)
        ));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.search.as_ref().unwrap().counts(), (2, 2));
        key(&mut app, KeyCode::Enter, KeyModifiers::SHIFT);
        assert_eq!(app.search.as_ref().unwrap().counts(), (1, 2));
        key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        assert!(app.search.is_none());
        // Esc selects the current match, which is the last "match" on line 11.
        let start = app.buffer().text().line_to_char(11);
        assert_eq!(app.buffer().selections()[0].anchor, start);
        assert_eq!(app.buffer().selections()[0].head, start + 5);
        assert!(app.buffer().has_selection());
    }

    #[test]
    fn scroll_thumbs_appear_on_movement_and_expire() {
        let mut app = App::for_tests(vec![]);
        app.paste(&"line\n".repeat(80));
        key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
        let initial = Frame::build(&mut app, 80, 12, None);
        assert!(initial.panes[0].as_ref().unwrap().scroll_rows.is_empty());
        key(&mut app, KeyCode::End, KeyModifiers::CONTROL);
        let mut scrolled = Frame::build(&mut app, 80, 12, Some(&initial));
        let pane = scrolled.panes[0].as_mut().unwrap();
        assert!(!pane.scroll_rows.is_empty());
        pane.scroll_until = Some(Instant::now());
        let expired = Frame::build(&mut app, 80, 12, Some(&scrolled));
        assert!(expired.panes[0].as_ref().unwrap().scroll_rows.is_empty());

        key(&mut app, KeyCode::F(1), KeyModifiers::NONE);
        let initial = Frame::build(&mut app, 80, 12, None);
        for _ in 0..12 {
            key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        }
        let mut scrolled = Frame::build(&mut app, 80, 12, Some(&initial));
        assert!(scrolled.popup_scroll_until.is_some());
        scrolled.popup_scroll_until = Some(Instant::now());
        let expired = Frame::build(&mut app, 80, 12, Some(&scrolled));
        assert!(expired.popup_scroll_until.is_none());
    }

    fn mouse(app: &mut App, frame: &Frame, kind: MouseEventKind, column: u16, row: u16) {
        app.mouse(
            MouseEvent {
                kind,
                column,
                row,
                modifiers: KeyModifiers::NONE,
            },
            frame.hit_at(column, row),
        );
    }

    #[test]
    fn split_keeps_cursor_state_and_does_not_scroll_the_other_pane() {
        let mut app = App::for_tests(vec![]);
        app.paste(&"sample row\n".repeat(30));
        key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
        pane_key(&mut app, '3');
        let frame = Frame::build(&mut app, 81, 12, None);
        let left = frame.panes[0].as_ref().unwrap();
        let right = frame.panes[1].as_ref().unwrap();
        assert_eq!(left.rect.height, 12);
        assert_eq!(right.rect.height, 12);
        mouse(
            &mut app,
            &frame,
            MouseEventKind::Down(MouseButton::Left),
            right.rect.x + 6,
            2,
        );
        let right_caret = app.buffer().selections()[0].head;
        assert!(right_caret > 0);
        mouse(
            &mut app,
            &frame,
            MouseEventKind::ScrollDown,
            right.rect.x + 6,
            2,
        );
        let frame = Frame::build(&mut app, 81, 12, Some(&frame));
        assert_eq!(
            frame.panes[0].as_ref().unwrap().viewport.rows[0].index.line,
            0
        );
        assert_eq!(
            frame.panes[1].as_ref().unwrap().viewport.rows[0].index.line,
            3
        );
        pane_key(&mut app, 'o');
        assert_eq!(app.buffer().selections()[0].head, 0);
        app.paste("!");
        pane_key(&mut app, 'o');
        assert_eq!(app.buffer().selections()[0].head, right_caret + 1);
    }

    #[test]
    fn saved_diff_aligns_both_orientations_and_keeps_its_baseline_read_only() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("sample");
        let unchanged = (0..18).map(|line| format!("{line}\n")).collect::<String>();
        std::fs::write(&file, format!("start\n{unchanged}")).unwrap();
        let mut app = App::for_tests(vec![file.clone()]);
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        app.paste("inserted\n");
        pane_key(&mut app, 'v');
        settle_git(&mut app);
        let frame = Frame::build(&mut app, 73, 11, None);
        assert!(matches!(
            frame.hit_at(8, 1).unwrap().target,
            HitTarget::Editor(None)
        ));
        let left = frame.panes[0].as_ref().unwrap();
        let right = frame.panes[1].as_ref().unwrap();
        assert_eq!(left.viewport.rows[1].screen_row, 2);
        assert_eq!(right.viewport.rows[2].screen_row, 2);
        mouse(&mut app, &frame, MouseEventKind::ScrollDown, 8, 2);
        let frame = Frame::build(&mut app, 73, 11, Some(&frame));
        assert_eq!(
            frame.panes[0].as_ref().unwrap().viewport.rows[0].index.line,
            2
        );
        assert_eq!(
            frame.panes[1].as_ref().unwrap().viewport.rows[0].index.line,
            3
        );

        pane_key(&mut app, '2');
        let frame = Frame::build(&mut app, 73, 11, Some(&frame));
        let lower = frame.panes[1].as_ref().unwrap();
        assert_eq!(lower.rect.y, 6);
        assert_eq!(lower.viewport.rows[0].index.line, 3);
        assert!(matches!(
            frame.hit_at(8, 4).unwrap().target,
            HitTarget::Status(_)
        ));
        assert!(matches!(
            frame.hit_at(8, 10).unwrap().target,
            HitTarget::Status(_)
        ));
        pane_key(&mut app, 'o');
        app.paste("read-only");
        assert!(!app.buffer().text().to_string().contains("read-only"));
        pane_key(&mut app, 'o');
        key(&mut app, KeyCode::Char('s'), KeyModifiers::CONTROL);
        assert_eq!(app.pane_buffer(0).text(), app.pane_buffer(1).text());
        assert!(std::fs::read_to_string(file).unwrap().contains("inserted"));
    }

    #[test]
    fn popup_dismissal_and_status_actions_use_the_pane_under_the_pointer() {
        let mut app = App::for_tests(vec![]);
        pane_key(&mut app, '2');
        let frame = Frame::build(&mut app, 80, 19, None);
        let status = frame.panes[1].as_ref().unwrap();
        let (position, _) = status
            .status_hits
            .iter()
            .find(|(_, item)| matches!(item, StatusItem::Pos))
            .unwrap();
        let status_y = status.rect.y + status.rect.height - 1;
        mouse(
            &mut app,
            &frame,
            MouseEventKind::Down(MouseButton::Left),
            position.start as u16,
            status_y,
        );
        assert_eq!(app.active_pane(), 1);
        // The position item runs `nav:goto_line`, which asks for a line.
        assert!(matches!(
            app.popup,
            Some(Popup::Prompt(crate::app::Prompt {
                kind: crate::app::PromptKind::GotoLine,
                ..
            }))
        ));
        let frame = Frame::build(&mut app, 80, 19, Some(&frame));
        mouse(
            &mut app,
            &frame,
            MouseEventKind::Down(MouseButton::Left),
            0,
            0,
        );
        assert!(app.popup.is_none());
        assert_eq!(app.active_pane(), 1);

        let frame = Frame::build(&mut app, 80, 19, Some(&frame));
        mouse(
            &mut app,
            &frame,
            MouseEventKind::Down(MouseButton::Left),
            0,
            8,
        );
        assert_eq!(app.active_pane(), 0);
        assert!(matches!(
            &app.popup,
            Some(Popup::List(List { title, .. })) if title == "Switch buffer"
        ));
        let frame = Frame::build(&mut app, 80, 19, Some(&frame));
        let popup = frame.popup.as_ref().unwrap();
        let item = popup
            .rows
            .iter()
            .position(|row| row.menu_index == Some(0))
            .unwrap();
        mouse(
            &mut app,
            &frame,
            MouseEventKind::Down(MouseButton::Left),
            popup.rect.x,
            popup.rect.y + item as u16,
        );
        assert!(app.popup.is_none());
    }

    #[test]
    fn whitespace_inside_a_selection_keeps_the_selection_style() {
        let mut app = App::for_tests(vec![]);
        app.paste("a b\tc");
        key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
        for _ in 0..5 {
            key(&mut app, KeyCode::Right, KeyModifiers::SHIFT);
        }
        let frame = Frame::build(&mut app, 80, 6, None);
        let spans = frame.panes[0].as_ref().unwrap().row(0).styled_spans();
        // The marks are drawn in the selection style, so the whole selected run is one span.
        // A whitespace color on the marks would split it.
        assert!(
            spans
                .iter()
                .any(|(text, style)| text.ends_with("a·b→c") && *style == Style::Reverse),
            "{spans:?}"
        );
    }

    /// Rows below the last line show `~` in the leftmost gutter column, and stay blank in
    /// the text area.
    #[test]
    fn rows_below_the_last_line_show_a_tilde_in_the_gutter() {
        let mut app = App::for_tests(vec![]);
        app.paste("one\ntwo");
        let frame = Frame::build(&mut app, 40, 6, None);
        let pane = frame.panes[0].as_ref().unwrap();
        let shown = pane.viewport.rows.len();
        assert_eq!(shown, 2);
        assert!(!pane.row(pane.rect.y).plain_text().starts_with('~'));
        for y in shown..pane.body.len() {
            let text = pane.row(pane.rect.y + y as u16).plain_text();
            assert!(text.starts_with('~'), "{text:?}");
            assert_eq!(text.trim_end(), "~", "{text:?}");
        }
    }

    /// With no gutter columns, the `~` takes the first text column, after the marker column.
    #[test]
    fn the_tilde_goes_in_the_first_text_column_when_there_is_no_gutter() {
        let theme = crate::config::Config::defaults().unwrap().theme;
        let geometry = |gutter: bool, markers: bool| Geometry {
            width: 6,
            number_width: 0,
            diagnostic_gutter: false,
            diff_gutter: gutter,
            markers,
            text_width: 4,
            left: 0,
        };
        assert_eq!(
            past_end_row(geometry(false, false), 6, &theme).plain_text(),
            "~     "
        );
        assert_eq!(
            past_end_row(geometry(false, true), 6, &theme).plain_text(),
            " ~    "
        );
        assert_eq!(
            past_end_row(geometry(true, false), 6, &theme).plain_text(),
            "~     "
        );
        let styled = past_end_row(geometry(true, false), 6, &theme).styled_spans();
        assert!(
            styled
                .iter()
                .any(|(text, style)| text == "~" && *style != Style::Plain)
        );
    }

    #[test]
    fn editing_a_row_reuses_its_neighbors_and_emits_only_changed_cells() {
        let mut app = App::for_tests(vec![]);
        app.paste("unchanged above\nabc\nunchanged below");
        key(&mut app, KeyCode::Home, KeyModifiers::CONTROL);
        key(&mut app, KeyCode::Down, KeyModifiers::NONE);
        key(&mut app, KeyCode::Right, KeyModifiers::NONE);
        let mut renderer = Renderer::default();
        let mut output = Vec::new();
        let old = Frame::build(&mut app, 80, 12, None);
        renderer.present(&mut output, old, false).unwrap();
        output.clear();
        let frame = Frame::build(&mut app, 80, 12, renderer.previous.as_ref());
        renderer.present(&mut output, frame, false).unwrap();
        assert!(output.is_empty());

        key(&mut app, KeyCode::Delete, KeyModifiers::NONE);
        key(&mut app, KeyCode::Char('Q'), KeyModifiers::SHIFT);
        let old = renderer.previous.as_ref().unwrap();
        let frame = Frame::build(&mut app, 80, 12, Some(old));
        let before = old.panes[0].as_ref().unwrap();
        let after = frame.panes[0].as_ref().unwrap();
        assert!(std::ptr::eq(before.row(0), after.row(0)));
        assert!(std::ptr::eq(before.row(2), after.row(2)));
        assert_eq!(after.row(1).damage(before.row(1)), 7..8);
        renderer.present(&mut output, frame, false).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains('Q'));
        assert!(!output.contains("unchanged"));
        assert!(!output.contains("\u{1b}[2J"));
    }
}
