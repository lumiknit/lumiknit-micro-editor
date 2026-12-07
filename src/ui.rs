mod editor;
mod popup;
pub(crate) mod screen;
mod status;

use crate::popup::render::{Overlay, search_overlay};
use crate::{
    app::{App, Edge, Hit, HitTarget},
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

/// A row of an aligned compare pane where this side has no line: the text columns hold a
/// dimmed `-`, and the gutter stays blank.
fn filler_row(span: Range<usize>, width: usize) -> Row {
    let mut row = Row::default();
    row.spaces(span.start, Style::Plain);
    row.push(&"-".repeat(span.len()), span.len(), Style::Dim);
    row.spaces(width.saturating_sub(span.end), Style::Plain);
    row
}

/// Which way a drag at `(x, y)` scrolls, relative to the pane. `span` is the text columns and
/// `rows` the editor rows. The first and last of each count as the edge, and so does anything
/// past them.
fn edge_at(span: Range<i32>, rows: i32, x: i32, y: i32) -> Edge {
    Edge {
        dx: if x <= span.start {
            -1
        } else if x + 1 >= span.end {
            1
        } else {
            0
        },
        dy: if y <= 0 {
            -1
        } else if y + 1 >= rows {
            1
        } else {
            0
        },
    }
}

/// The row of a pane with no line at `index`: the aligned filler, or else the past-end or
/// blank row.
fn gap_row<'a>(
    filled: &[bool],
    index: usize,
    filler: &'a Row,
    past_end: Option<&'a Row>,
    blank: &'a Row,
) -> &'a Row {
    if filled.get(index) == Some(&true) {
        filler
    } else {
        past_end.unwrap_or(blank)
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
    /// Aligned compare panes only: the rows where the other side has lines and this side
    /// has none. They show a dimmed `-` across the text.
    filled: Vec<bool>,
    filler: Row,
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
        let filled: Vec<bool> = match parts.aligned {
            Some((alignment, top)) => (0..usize::from(height))
                .map(|row| body[row].is_none() && top + row < alignment.len)
                .collect(),
            None => Vec::new(),
        };
        let filler = filler_row(viewport.text_span(), width);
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
                        || gap_row(&filled, index, &filler, past_end.as_ref(), blank.as_ref()),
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
            filled,
            filler,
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

    /// The hit for a drag that started in this pane, with the pointer anywhere on screen. The
    /// cell is clamped into the editor rows and the pane's columns, and the edge says which
    /// way the pointer went past them.
    fn captured(&self, pane: usize, x: u16, y: u16) -> Hit {
        let rel_x = i32::from(x) - i32::from(self.rect.x);
        let rel_y = i32::from(y) - i32::from(self.rect.y);
        let rows = (i32::from(self.rect.height) - 1).max(1);
        let cols = i32::from(self.rect.width).max(1);
        let span = self.viewport.text_span();
        let edge = edge_at(span.start as i32..span.end as i32, rows, rel_x, rel_y);
        let cx = rel_x.clamp(0, cols - 1) as usize;
        let cy = rel_y.clamp(0, rows - 1) as usize;
        Hit {
            pane,
            target: HitTarget::Editor(self.viewport.position_at(cx, cy)),
            edge,
        }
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
                    gap_row(
                        &self.filled,
                        row,
                        &self.filler,
                        self.past_end.as_ref(),
                        self.blank.as_ref(),
                    )
                },
                |cached| &cached.paint,
            )
        }
    }

    fn target(&self, x: u16, y: u16) -> (HitTarget, Edge) {
        let x = usize::from(x - self.rect.x);
        let y = usize::from(y - self.rect.y);
        let height = usize::from(self.rect.height);
        if y + 1 == height {
            let target = HitTarget::Status(
                self.status_hits
                    .iter()
                    .find(|(range, _)| range.contains(&x))
                    .map(|(_, item)| *item),
            );
            (target, Edge::default())
        } else {
            let span = self.viewport.text_span();
            let rows = height as i32 - 1;
            let edge = edge_at(span.start as i32..span.end as i32, rows, x as i32, y as i32);
            (HitTarget::Editor(self.viewport.position_at(x, y)), edge)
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
                edge: Edge::default(),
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
            frame.rect.contains(x, y).then(|| {
                let (target, edge) = frame.target(x, y);
                Hit { pane, target, edge }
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

    /// The hit for a drag that started in `pane`, even when the pointer is outside it.
    pub fn captured_hit(&self, pane: usize, column: u16, row: u16) -> Option<Hit> {
        let frame = self.previous.as_ref()?.panes.get(pane)?.as_ref()?;
        Some(frame.captured(pane, column, row))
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
mod tests;
