//! The document canvas: a custom GPUI `Element` on core GPUI APIs only
//! (ADR-0001). It shapes and paints just the visible lines, so cost does not
//! grow with document length, and handles mouse placement and scrolling.
//! Lines wrap into rows at the view's text column (`wrap.rs`); the geometry
//! holds each line's rows, estimated until the line is first painted.

use crate::appearance::current as pal;
use crate::code_font::code_family;
use crate::geometry::Geometry;
use crate::live::heading_scale;
use crate::preview::{LineView, RunStyle};
use crate::tables::{CellView, RowKind, TableRow};
use crate::wrap::{Column, Rows};
use crate::{Editor, FONT_SIZE, LINE_H, PAD};
use gpui_kit::*;
use markaround_syntax::decorate::Alert;
use markaround_table::Align;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

mod measure;
mod paint;
mod pointer;
mod scroll;
mod shape;
mod table;
#[cfg(test)]
mod tests;

use paint::*;
use scroll::*;
pub(crate) use scroll::{ScrollAnchor, ScrollDrag};
use shape::*;
use table::*;
pub(crate) use table::{Chrome, TableBarDrag, TableScrolls};

/// Room for one block quote's bar, by which quoted text is indented.
pub(crate) const QUOTE_STEP: f32 = 16.0;
/// How far a code block's background starts left of its text.
pub(crate) const CODE_INSET: f32 = 6.0;
const QUOTE_BAR_W: f32 = 3.0;
const CHECKBOX: f32 = 13.0;
/// Space between a table cell's border and its text.
pub(crate) const CELL_PAD: f32 = 8.0;
/// The narrowest a table column's text area is drawn.
pub(crate) const MIN_CELL_W: f32 = 16.0;

/// How far a line's text is indented to make room for its quote bars.
pub(crate) fn indent(view: &LineView) -> Pixels {
    px(QUOTE_STEP * view.quotes.len() as f32)
}
const AGENT_TINT_ALPHA: f32 = 0.35;

/// A fenced code block as painted (Live Preview, Reading Mode), in window
/// coordinates: while the pointer is over it, its copy button shows at the
/// right of its header row. Kept for hit-testing.
pub(crate) struct CodeBox {
    /// The block, fences included, in document offsets.
    pub block: Range<usize>,
    pub left: Pixels,
    pub right: Pixels,
    pub top: Pixels,
    pub bottom: Pixels,
    /// The copy button, when the header row is painted and the pane is
    /// wide enough for it. Laid out whether shown or not, so a click that
    /// beats the hover repaint still lands.
    pub button: Option<Bounds<Pixels>>,
    /// The button right of it that opens a Diagram's menu, when the block
    /// is one and its picture shows.
    pub menu: Option<Bounds<Pixels>>,
}

/// What of a fenced code block is under the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodeHit {
    Block,
    Copy,
    /// The button that opens a Diagram's menu.
    Menu,
}

/// A Diagram as painted, for hit-testing: where its picture and error are.
struct DiagramBox {
    lines: Range<usize>,
    /// Its source is hidden: a click on it reveals the source.
    hidden: bool,
    bounds: Bounds<Pixels>,
}

impl CodeBox {
    fn contains(&self, p: Point<Pixels>) -> bool {
        self.left <= p.x && p.x < self.right && self.top <= p.y && p.y < self.bottom
    }
}

/// The copy button's height, and its padding either side of its label.
const COPY_H: f32 = 18.0;
const COPY_PAD: f32 = 6.0;
/// The width of the button that opens a Diagram's menu, and its gap.
const MENU_W: f32 = 20.0;
const MENU_GAP: f32 = 4.0;
/// How strongly the veil over an out-of-date Diagram, and the tint over
/// one holding a match or a selection, cover it.
const STALE_ALPHA: f32 = 0.55;
const DIAGRAM_TINT_ALPHA: f32 = 0.3;
const DIAGRAM_CURRENT_ALPHA: f32 = 0.55;
/// Space between Front Matter's fence, which shows, and its badge.
const BADGE_GAP: f32 = 8.0;

/// What the last paint produced, kept for mouse hit-testing. It is dropped
/// whenever the text changes, because it no longer matches the buffer.
pub(crate) struct CanvasLayout {
    pub(crate) bounds: Bounds<Pixels>,
    lines: Vec<PaintedLine>,
    /// The geometry these lines were painted with. Moving the caret into or
    /// out of a table changes the current one; hit-tests use this.
    geometry: Rc<Geometry>,
    /// The scroll offset these lines were painted at.
    scroll_y: Pixels,
    max_scroll: Pixels,
    /// Whole lines that fit in the viewport (for Page Up/Down).
    pub(crate) page_lines: usize,
    /// The grid tables painted, with their chrome.
    pub(crate) tables: Vec<TableBox>,
    /// The placeholders of blocked remote images: a click loads them.
    pub(crate) remote_buttons: Vec<Bounds<Pixels>>,
    /// The fenced code blocks painted.
    pub(crate) code_boxes: Vec<CodeBox>,
    /// The Diagrams painted.
    diagrams: Vec<DiagramBox>,
    /// The canvas's hitbox: hovered unless something is over it.
    pub(crate) hitbox: Hitbox,
    /// The window x where the text column starts.
    pub(crate) text_left: Pixels,
    /// The vertical scrollbar, when the Document is taller than the view.
    pub(crate) scrollbar: Option<Scrollbar>,
    /// The Appearance its lines were shaped in: their colours are theirs.
    appearance: crate::appearance::Appearance,
}

impl CanvasLayout {
    /// The Diagram painted at `p`, if its source is hidden.
    fn hidden_diagram(&self, p: Point<Pixels>) -> Option<&DiagramBox> {
        self.diagrams
            .iter()
            .find(|d| d.hidden && d.bounds.contains(&p))
    }
}

/// The canvas of one view of a Document (`views.rs`).
pub(crate) struct EditorCanvas {
    editor: Entity<Editor>,
    view: crate::views::ViewId,
}

impl EditorCanvas {
    pub fn new(editor: Entity<Editor>, view: crate::views::ViewId) -> Self {
        Self { editor, view }
    }
}

/// One row of text to paint: where, how tall, and the left and right it is
/// cut off at (a line that doesn't wrap, a table scrolled sideways).
type TextRow = (Point<Pixels>, Pixels, ShapedLine, Option<(Pixels, Pixels)>);

pub(crate) struct Prepaint {
    lines: Vec<TextRow>,
    /// Row backgrounds (table stripes), under inline code backgrounds.
    under: Vec<PaintQuad>,
    quads: Vec<PaintQuad>,
    /// Over the text: fades where lines that don't wrap are cut off.
    over: Vec<PaintQuad>,
    /// Code blocks' copy buttons, over the fades: a box and its label.
    buttons: Vec<(PaintQuad, TextRow)>,
    /// Check marks in ticked task checkboxes, drawn over the text.
    checks: Vec<Path>,
    caret: Option<PaintQuad>,
    /// Where dragged image files would go (`attach.rs`), drawn like the
    /// caret but in its own colour, focused or not.
    drop_caret: Option<PaintQuad>,
    /// Focus mode's veils over the lines outside the caret's block.
    dim: Vec<Bounds<Pixels>>,
    /// Block images' pixels, drawn over the quads.
    images: Vec<(Bounds<Pixels>, std::sync::Arc<RenderImage>)>,
    layout: CanvasLayout,
    hitbox: Hitbox,
}

/// The lines measured for this frame: each one's view and rows. A table
/// row drawn as a grid has no rows but its cells', laid out as if its table
/// were not scrolled sideways.
type Frame = HashMap<usize, (LineView, Rows, Vec<PaintedCell>)>;

impl Element for EditorCanvas {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepaint {
        let line_h = px(LINE_H);
        let pad = px(PAD);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let active = window.is_window_active();
        let view_id = self.view;
        self.editor.update(cx, |e, cx| {
            e.in_view(view_id, |e| {
                e.attach_images(cx);
                e.attach_diagrams(cx);
                // A file drag that left the window, or was dropped elsewhere,
                // sends this Editor nothing more.
                if !cx.has_active_drag() {
                    e.view.drop_hint = None;
                }
                let column =
                    Column::for_canvas(f32::from(bounds.size.width), e.view.mode.rendered());
                e.view.column = column;
                // Block image heights depend on the column and the display.
                e.view.metrics = (column.width, window.scale_factor());
                let text_left = bounds.left() + px(column.left);
                let col_right = text_left + px(column.width);
                // Where lines that don't wrap (other than code) are cut off:
                // short of the scrollbar.
                let cut_right = bounds.right() - px(SCROLLBAR_HIT);
                // The last frame's layout holds the geometry it was painted
                // with: let it go, so measuring changes this one in place.
                let painted_at = e.view.layout.take().map(|l| l.scroll_y);
                drop(e.geometry_rc());
                let scroll_before = e.view.scroll_y;
                let n_lines = e.buffer.len_lines();
                let view_h = bounds.size.height;
                let mut frame = Frame::new();

                // The line that was at the top stays there, through edits
                // and lines above it changing height (re-wrapped, measured);
                // while typing, the caret's line does.
                let mut keep = None;
                if let Some(a) = e.view.scroll_anchor.take() {
                    let edited = e.view.follow_caret && a.revision != e.buffer.revision();
                    if let Some((line, dy)) = a.held(e, edited) {
                        let top = e.view.geometry.y_of(line);
                        e.view.scroll_y = px(top + dy) + (e.view.scroll_y - a.scroll_y);
                        keep = Some(line);
                    }
                }
                // With a line held, not clamped until what is in view is
                // measured: by the estimates, the held line may seem to
                // need a scroll offset past either end.
                if keep.is_none() {
                    e.view.scroll_y = e.view.scroll_y.clamp(px(0.), e.max_scroll(view_h));
                }
                // A request to scroll to the top dropped before it was met
                // (`follow_caret` cleared) must not apply to a later one.
                if !e.view.follow_caret {
                    e.view.reveal_top = false;
                }
                let mut scrolled_x = false;
                // Wait for a real viewport before consuming the request.
                if e.view.follow_caret && view_h > px(0.) {
                    // Where the caret is on screen depends on the lines
                    // between it and the held one, which an edit put back
                    // to estimates: measure what is in view first, or the
                    // view would jump by how far off they are.
                    // Not for a jump to the top of the view, wherever it is.
                    if keep.is_some() && !e.view.reveal_top {
                        e.measure_in_view(keep, view_h, window, &mut frame);
                    }
                    // In a Diagram drawn in Reading Mode, its header row.
                    let line = e.buffer.line_of(e.view.caret);
                    let caret_line = e.view.geometry.shown_line(line);
                    e.measure(caret_line, window, &mut frame);
                    let row = e.caret_row(caret_line, &frame);
                    let g = &e.view.geometry;
                    let row_h = px(g.row_h(caret_line));
                    let line_top = px(g.y_of(caret_line) + PAD);
                    let caret_top = line_top + row_h * row as f32;
                    // Keep a margin, but never more than fits around one row.
                    let margin = pad.min(((view_h - row_h) / 2.).max(px(0.)));
                    // Of a Diagram, the whole picture if there is room.
                    let caret_h = if line == caret_line {
                        row_h
                    } else {
                        px(g.height(caret_line)).min(view_h - margin * 2.)
                    };
                    if std::mem::take(&mut e.view.reveal_top) {
                        // A jump to a heading (the Outline): its line at the top.
                        e.view.scroll_y = line_top - margin;
                    } else if caret_top - margin < e.view.scroll_y {
                        e.view.scroll_y = caret_top - margin;
                    } else if caret_top + caret_h + margin > e.view.scroll_y + view_h {
                        e.view.scroll_y = caret_top + caret_h + margin - view_h;
                    }
                    e.view.scroll_y = e.view.scroll_y.clamp(px(0.), e.max_scroll(view_h));
                    e.view.follow_caret = false;
                    // Measuring what is around it must not move it.
                    keep = Some(caret_line);
                    // Nor sideways, in a wide table.
                    scrolled_x = e.follow_caret_in_table(caret_line, &frame, window);
                }
                e.measure_in_view(keep, view_h, window, &mut frame);
                // Keep the IME candidate window next to the text when it moves.
                if e.view.marked.is_some() && (scrolled_x || e.view.scroll_y != scroll_before) {
                    window.invalidate_character_coordinates();
                }
                let geometry = e.view.geometry.clone();
                let g = &*geometry;
                let max_scroll = (px(g.y_of(n_lines) + 2.0 * PAD) - view_h).max(px(0.));
                let focused = e.view.focus.is_focused(window) && active;
                // Reading Mode has no caret to type at, nor table chrome.
                let reading = e.view.mode == crate::live::ViewMode::Reading;
                let show_caret = focused && !reading;
                // Focus mode: the lines outside the caret's block are dimmed.
                let lit = e.focus_lines();
                let mut dim: Vec<Bounds<Pixels>> = vec![];
                let scroll_y = e.view.scroll_y;
                if painted_at.is_some_and(|y| y != scroll_y) {
                    // Scrolled by the keyboard, the scrollbar or the caret:
                    // the block under the pointer moved with the text; the
                    // next mouse move finds it again.
                    e.view.code_hover = None;
                }

                let (first, last) = painted_range(g, scroll_y, view_h, n_lines);
                let caret_line = g.shown_line(e.buffer.line_of(e.view.caret));
                e.view.scroll_anchor = Some(ScrollAnchor {
                    caret: e.line_in_view(caret_line, view_h).then(|| {
                        (
                            e.buffer.line_start(caret_line),
                            f32::from(scroll_y) - g.y_of(caret_line),
                        )
                    }),
                    offset: e.buffer.line_start(first),
                    revision: e.buffer.revision(),
                    dy: f32::from(scroll_y) - g.y_of(first),
                    scroll_y,
                });
                let color: Hsla = pal().text.into();
                let sel_color: Hsla = pal().selection.into();
                let sel = e.sel();
                // Agent Edits fading out, under the selection: those on the
                // painted lines. Only a tint actually drawn in view keeps
                // frames coming while it fades (`tint_shows`).
                let painted_bytes = e.buffer.line_start(first)..if last < n_lines {
                    e.buffer.line_start(last)
                } else {
                    e.buffer.len_bytes()
                };
                // Find Bar matches (`find.rs`), under the tints: the current
                // one strongly. They never fade, so they ask for no frames.
                let finds: Vec<(std::ops::Range<usize>, Hsla)> = e
                    .find_highlights(painted_bytes.clone())
                    .into_iter()
                    .map(|(r, current)| {
                        let c = if current {
                            pal().find_current
                        } else {
                            pal().find_match
                        };
                        (r, c.into())
                    })
                    .collect();
                let tints: Vec<(std::ops::Range<usize>, Hsla)> = e
                    .agent_tints(std::time::Instant::now(), painted_bytes)
                    .into_iter()
                    .map(|(r, k)| {
                        let mut c: Hsla = pal().agent_tint.into();
                        c.a = AGENT_TINT_ALPHA * k;
                        (r, c)
                    })
                    .collect();
                let mut tint_shown = false;
                let marked = e.view.marked.clone();
                // The caret's cell, when it is in a table drawn as a grid.
                let cell_cursor = e.cell_cursor().map(|c| (c.line_of_row(c.row), c.col));
                let cell_sel = e.cell_selection().map(|(_, s)| s);
                let mut boxes: Vec<TableBox> = vec![];

                let mut lines: Vec<TextRow> = vec![];
                let mut quads = vec![];
                let mut under = vec![];
                let mut over = vec![];
                let mut checks = vec![];
                let mut images = vec![];
                let mut remote_buttons = vec![];
                let looks = e.diagram_looks();
                let mut diagrams: Vec<DiagramBox> = vec![];
                // The rows of fenced code blocks: (block, header row, top,
                // bottom, left). A Diagram's picture is part of its row.
                let mut code_rows: Vec<(Range<usize>, bool, Pixels, Pixels, Pixels)> = vec![];
                let mut painted = vec![];
                // Where the text of lines outside grid tables is drawn, from
                // the text area's left edge (bullets, checkboxes and quote bars
                // included); table chrome keeps off it.
                let mut content: Vec<Bounds<Pixels>> = vec![];
                let mut caret = None;
                let mut drop_caret = None;
                let drop_hint = e.view.drop_hint;
                for line in first..last {
                    if g.hidden(line) {
                        continue;
                    }
                    let (top, h) = (g.y_of(line), px(g.height(line)));
                    if lit.as_ref().is_some_and(|l| !l.contains(&line)) {
                        let y = bounds.top() + pad + px(top) - scroll_y;
                        match dim.last_mut() {
                            Some(d) if d.bottom() == y => d.size.height += h,
                            _ => dim.push(Bounds::new(
                                point(bounds.left(), y),
                                size(bounds.size.width, h),
                            )),
                        }
                    }
                    // Every line in view was measured; should one not have
                    // been, it is shaped now as it is.
                    let (view, rows, mut cells) = match frame.remove(&line) {
                        Some(m) => m,
                        None => e.shape_line(line, window),
                    };
                    if let Some(t) = &view.table {
                        let top = bounds.top() + pad + px(top) - scroll_y;
                        // What shows of the table: its text column's width
                        // of it, from as far as it is scrolled.
                        let (total, max_x, scroll_x) = e.table_extent(t, window);
                        let left = text_left;
                        let right = (left + total - scroll_x).min(left + px(e.view.column.width));
                        for c in &mut cells {
                            c.x -= scroll_x;
                        }
                        let (under_from, quads_from) = (under.len(), quads.len());
                        table_quads(t, &cells, left, right, top, h, &mut under, &mut quads);
                        for c in &cells {
                            for (i, _, text) in c.rows.iter() {
                                let at = point(left + c.row_x(i), top + px(LINE_H) * i as f32);
                                lines.push((at, px(LINE_H), text.clone(), Some((left, right))));
                            }
                        }
                        if t.kind != RowKind::Delimiter {
                            // Faded into the row's own fill where there is
                            // more to scroll to.
                            let bg = match t.kind {
                                RowKind::Body(i) if i % 2 == 0 => pal().background,
                                _ => pal().table_stripe,
                            };
                            if scroll_x < max_x {
                                over.push(cut_fade(right, top, h, bg));
                            }
                            if scroll_x > px(0.) {
                                over.push(cut_fade_left(left, top, h, bg));
                            }
                        }
                        let row = match t.kind {
                            RowKind::Header => Some(0),
                            RowKind::Body(i) => Some(i + 1),
                            RowKind::Delimiter => None,
                        };
                        let col_x: Vec<_> = cells
                            .iter()
                            .map(|c| {
                                let (x0, x1) = (left + c.x, left + c.x + c.w);
                                (x0.clamp(left, right), x1.clamp(left, right))
                            })
                            .collect();
                        if boxes.last().is_none_or(|b| b.lines != t.lines) {
                            boxes.push(TableBox {
                                lines: t.lines.clone(),
                                span_start: e.buffer.line_start(t.lines.start),
                                left,
                                right,
                                top,
                                bottom: top + h,
                                rows: vec![],
                                cols: vec![],
                                chrome: vec![],
                                shown: false,
                                caret_in: t.caret_line.is_some(),
                                scroll_x,
                                max_x,
                                bar: None,
                            });
                        }
                        if let Some(b) = boxes.last_mut() {
                            b.bottom = top + h;
                            if b.cols.is_empty() {
                                b.cols = col_x;
                            }
                            b.rows.extend(row.map(|r| (r, top, top + h)));
                        }
                        // Find matches and Agent Edit tints: the part of
                        // each cell's text they cover.
                        let (start, end) = (e.buffer.line_start(line), e.buffer.line_end(line));
                        for ((r, tint), fades) in finds_over(&finds, start, end, true)
                            .iter()
                            .map(|t| (t, false))
                            .chain(
                                tints
                                    .iter()
                                    .filter(|(r, _)| r.start <= end && start < r.end)
                                    .map(|t| (t, true)),
                            )
                        {
                            let d = |o: usize| view.disp_of(o.clamp(start, end) - start);
                            let (ds, de) = (d(r.start), d(r.end));
                            for c in &cells {
                                let (a, b) = (ds.max(c.disp.start), de.min(c.disp.end));
                                if a < b {
                                    for q in c.boxes(a, b, point(left, top)) {
                                        let shows = q.left() < right && q.right() > left;
                                        tint_shown |= fades && shows && tint_shows(&q, &bounds);
                                        quads.push(fill(q, *tint));
                                    }
                                }
                            }
                        }
                        // Selected cells.
                        let in_sel = cell_sel
                            .as_ref()
                            .filter(|s| s.lines_start == t.lines.start)
                            .zip(row)
                            .filter(|(s, r)| s.rows().contains(r));
                        if let Some((s, _)) = in_sel {
                            for c in s.cols().filter_map(|c| cells.get(c)) {
                                quads.push(fill(
                                    Bounds::new(point(left + c.x, top), size(c.w, h)),
                                    sel_color,
                                ));
                            }
                        }
                        // Reading Mode keeps tables as grids under any
                        // selection: each cell shows its part of it, a cell
                        // the selection runs through whole.
                        if reading && !sel.is_empty() {
                            let (start, end) = (e.buffer.line_start(line), e.buffer.line_end(line));
                            if sel.start <= end && start <= sel.end {
                                let d = |o: usize| view.disp_of(o.clamp(start, end) - start);
                                let (ds, de) = (d(sel.start), d(sel.end));
                                for c in &cells {
                                    let through = ds <= c.disp.start
                                        && c.disp.end <= de
                                        && (ds < c.disp.start || c.disp.end < de);
                                    let (a, b) = (ds.max(c.disp.start), de.min(c.disp.end));
                                    if through {
                                        let all = point(left + c.x, top);
                                        quads.push(fill(Bounds::new(all, size(c.w, h)), sel_color));
                                    } else if a < b {
                                        let boxes = c.boxes(a, b, point(left, top));
                                        quads.extend(boxes.into_iter().map(|b| fill(b, sel_color)));
                                    }
                                }
                            }
                        }
                        // The caret, and a selection or composition, are inside
                        // the caret's cell: anything wider shows the table raw.
                        let here = cell_cursor.filter(|(l, _)| *l == line);
                        if let Some(c) = here.and_then(|(_, col)| cells.get(col)) {
                            let start = e.buffer.line_start(line);
                            let d = |o: usize| view.disp_of(o.saturating_sub(start));
                            let corner = point(left, top);
                            if !sel.is_empty() && !reading {
                                let boxes = c.boxes(d(sel.start), d(sel.end), corner);
                                quads.extend(boxes.into_iter().map(|b| fill(b, sel_color)));
                            }
                            if let Some(m) = &marked {
                                for b in c.boxes(d(m.start), d(m.end), corner) {
                                    quads.push(fill(
                                        Bounds::from_corners(
                                            point(b.left(), b.bottom() - px(3.0)),
                                            point(
                                                b.right().max(b.left() + px(1.0)),
                                                b.bottom() - px(2.0),
                                            ),
                                        ),
                                        color,
                                    ));
                                }
                            }
                            // Out of what shows of the table, no caret.
                            let (row, x) = c.position(d(e.view.caret));
                            let x = left + x;
                            if show_caret && left <= x && x <= right {
                                let y = top + px(LINE_H) * row as f32;
                                caret = Some(fill(
                                    Bounds::new(point(x, y), size(px(2.0), px(LINE_H))),
                                    pal().caret,
                                ));
                            }
                        }
                        let start = e.buffer.line_start(line);
                        let in_row =
                            drop_hint.filter(|o| (start..=e.buffer.line_end(line)).contains(o));
                        if let Some(o) = in_row {
                            let d = view.disp_of(o - start);
                            if let Some(c) =
                                cells.iter().find(|c| c.disp.start <= d && d <= c.disp.end)
                            {
                                let (row, x) = c.position(d);
                                let x = left + x;
                                let y = top + px(LINE_H) * row as f32;
                                if left <= x && x <= right {
                                    drop_caret = Some(fill(
                                        Bounds::new(
                                            point(x - px(1.0), y),
                                            size(px(3.0), px(LINE_H)),
                                        ),
                                        pal().drop_caret,
                                    ));
                                }
                            }
                        }
                        // Fills, rules and selections stop where the
                        // cells' text is cut off.
                        for qs in [&mut under[under_from..], &mut quads[quads_from..]] {
                            clip_left(qs, left);
                            clip_right(qs, right);
                        }
                        painted.push(PaintedLine {
                            line,
                            rows: Rows::default(),
                            row_h: px(g.row_h(line)),
                            view,
                            wrap: None,
                            indent: px(0.),
                            cells,
                            shows: right - left,
                        });
                        continue;
                    }
                    let indent = indent(&view);
                    let row_h = px(g.row_h(line));
                    // A block image's line: a row of text, then the image.
                    let image = e.block_image_at(line);
                    // As is a Diagram's, then its picture and error.
                    let look = looks
                        .get(looks.partition_point(|d| d.lines.end <= line))
                        .filter(|d| d.line() == line && d.under() > 0.0);
                    let text_h = if image.is_some() || look.is_some() {
                        row_h
                    } else {
                        h
                    };
                    let block_h = if look.is_some() { h } else { text_h };
                    let origin = point(text_left + indent, bounds.top() + pad + px(top) - scroll_y);
                    let start = e.buffer.line_start(line);
                    let end = e.buffer.line_end(line);
                    let d = |o: usize| view.disp_of(o.clamp(start, end) - start);
                    // A display offset's point on the line, and its row's top.
                    let at = |o: usize| {
                        let (r, x) = rows.position(d(o));
                        point(origin.x + x, origin.y + row_h * r as f32)
                    };
                    if view.code_block && col_right > origin.x - px(CODE_INSET) {
                        quads.push(fill(
                            Bounds::from_corners(
                                point(origin.x - px(CODE_INSET), origin.y),
                                point(col_right, origin.y + block_h),
                            ),
                            pal().code_block_bg,
                        ));
                    }
                    if let Some(f) = &view.fence {
                        let left = origin.x - px(CODE_INSET);
                        code_rows.push((
                            f.block.clone(),
                            f.header,
                            origin.y,
                            origin.y + block_h,
                            left,
                        ));
                        // The badge, where the hidden fence was, or after
                        // Front Matter's fence, which shows.
                        if let Some(badge) = &f.badge {
                            let shaped = shape_small(badge, pal().muted, window);
                            let mut p = at(end);
                            if !view.display.is_empty() {
                                p.x += px(BADGE_GAP);
                            }
                            lines.push((p, row_h, shaped, Some((bounds.left(), col_right))));
                        }
                    }
                    block_quads(
                        &view,
                        &rows,
                        text_left,
                        col_right,
                        origin,
                        block_h,
                        row_h,
                        &mut quads,
                        &mut checks,
                    );
                    // A line that doesn't wrap is cut off at the column's
                    // edge (code) or short of the scrollbar, and fades there.
                    let wrap = e.wrap_width(line, &view);
                    let cut = (rows.count() == 1 && wrap.is_none()).then_some(if view.code_block {
                        col_right
                    } else {
                        cut_right
                    });
                    let marks_from = quads.len();
                    // Find matches and Agent Edit tints, under the
                    // selection, as it is drawn.
                    for ((r, tint), fades) in finds_over(&finds, start, end, false)
                        .iter()
                        .map(|t| (t, false))
                        .chain(
                            tints
                                .iter()
                                .filter(|(r, _)| r.start < end && r.end > start)
                                .map(|t| (t, true)),
                        )
                    {
                        for (row, x0, x1) in rows.spans(d(r.start), d(r.end)) {
                            let y = origin.y + row_h * row as f32;
                            let q = Bounds::from_corners(
                                point(origin.x + x0.min(x1), y),
                                point(origin.x + x0.max(x1), y + row_h),
                            );
                            tint_shown |= fades && tint_shows(&q, &bounds);
                            quads.push(fill(q, *tint));
                        }
                    }
                    // Selection: the part of each row inside the selection,
                    // plus a stub when the line break itself is selected.
                    if sel.start < sel.end && sel.start <= end && sel.end > start {
                        let spans = rows.spans(d(sel.start), d(sel.end));
                        let n = spans.len();
                        for (k, (r, x0, mut x1)) in spans.into_iter().enumerate() {
                            if k + 1 == n && sel.end > end {
                                x1 += px(6.0);
                            }
                            let y = origin.y + row_h * r as f32;
                            quads.push(fill(
                                Bounds::from_corners(
                                    point(origin.x + x0.min(x1), y),
                                    point(origin.x + x0.max(x1), y + row_h),
                                ),
                                sel_color,
                            ));
                        }
                    }
                    // IME composition: underline the marked text.
                    if let Some(m) = marked.as_ref().filter(|m| m.start < end && m.end > start) {
                        for (r, a, b) in rows.spans(d(m.start), d(m.end)) {
                            let y = origin.y + row_h * (r + 1) as f32;
                            quads.push(fill(
                                Bounds::from_corners(
                                    point(origin.x + a, y - px(3.0)),
                                    point(origin.x + b.max(a + px(1.0)), y - px(2.0)),
                                ),
                                color,
                            ));
                        }
                    }
                    if let Some(c) = cut {
                        clip_right(&mut quads[marks_from..], c);
                    }
                    if show_caret && e.view.caret >= start && e.view.caret <= end {
                        caret = Some(fill(
                            Bounds::new(at(e.view.caret), size(px(2.0), row_h)),
                            pal().caret,
                        ));
                    }
                    if let Some(o) = drop_hint.filter(|o| *o >= start && *o <= end) {
                        let p = at(o);
                        drop_caret = Some(fill(
                            Bounds::new(point(p.x - px(1.0), p.y), size(px(3.0), row_h)),
                            pal().drop_caret,
                        ));
                    }
                    let width = rows.width();
                    if width > px(0.) {
                        content.push(Bounds::from_corners(
                            point(text_left, origin.y),
                            point(origin.x + width, origin.y + text_h),
                        ));
                    }
                    if let Some(c) = cut.filter(|&c| origin.x + width > c) {
                        let bg = if view.code_block {
                            pal().code_block_bg
                        } else {
                            pal().background
                        };
                        over.push(cut_fade(c, origin.y, row_h, bg));
                    }
                    for (i, x, row) in rows.iter() {
                        let p = point(origin.x + x, origin.y + row_h * i as f32);
                        lines.push((p, row_h, row.clone(), cut.map(|c| (bounds.left(), c))));
                    }
                    if let Some(b) = &image {
                        let at = point(origin.x, origin.y + row_h + px(crate::images::GAP));
                        let r = block_image(
                            e,
                            b,
                            at,
                            window,
                            &mut quads,
                            &mut lines,
                            &mut over,
                            &mut images,
                        );
                        remote_buttons.extend(r);
                    }
                    if let Some(d) = look {
                        let at = Bounds::from_corners(
                            point(origin.x - px(CODE_INSET), origin.y + row_h),
                            point(col_right, origin.y + h),
                        );
                        // What is marked in source that does not show marks
                        // the whole picture.
                        let mut tint = None;
                        if d.hidden {
                            let start = e.buffer.line_start(d.lines.start);
                            let end = e.buffer.line_end(d.lines.end - 1);
                            let over = |r: &Range<usize>| r.start < end && start < r.end;
                            let found = finds.iter().filter(|f| over(&f.0));
                            let current: Hsla = pal().find_current.into();
                            for (_, c) in found {
                                if *c == current {
                                    tint = Some(c.opacity(DIAGRAM_CURRENT_ALPHA));
                                    break;
                                }
                                tint = Some(c.opacity(DIAGRAM_TINT_ALPHA));
                            }
                            if tint.is_none() && !sel.is_empty() && over(&sel) {
                                let c: Hsla = pal().accent.into();
                                tint = Some(c.opacity(DIAGRAM_TINT_ALPHA));
                            }
                        }
                        paint_diagram(
                            e,
                            d,
                            at,
                            origin.x,
                            tint,
                            window,
                            &mut quads,
                            &mut lines,
                            &mut over,
                            &mut images,
                        );
                        diagrams.push(DiagramBox {
                            lines: d.lines.clone(),
                            hidden: d.hidden,
                            bounds: at,
                        });
                    }
                    painted.push(PaintedLine {
                        line,
                        rows,
                        row_h,
                        view,
                        wrap,
                        indent,
                        cells: vec![],
                        shows: px(0.),
                    });
                }
                // Each fenced block's box, and its copy button while the
                // pointer is over it or its code was just copied.
                let mut code_boxes: Vec<CodeBox> = vec![];
                let mut buttons = vec![];
                // The button fits its wider label; shaped only when a block
                // is in view.
                let copy_w = if code_rows.is_empty() {
                    px(0.)
                } else {
                    shape_small("Copied", pal().muted, window).width + px(2. * COPY_PAD)
                };
                for (block, header, top, bottom, left) in code_rows {
                    match code_boxes.last_mut() {
                        Some(b) if b.block == block => b.bottom = bottom,
                        _ => code_boxes.push(CodeBox {
                            block,
                            left,
                            right: col_right,
                            top,
                            bottom,
                            button: None,
                            menu: None,
                        }),
                    }
                    if let Some(b) = code_boxes.last_mut().filter(|_| header) {
                        let row = (bottom - top).min(line_h);
                        let y = top + (row - px(COPY_H)) / 2.;
                        let mut right = col_right - px(COPY_PAD);
                        let line = e.buffer.line_of(b.block.start);
                        let drawn = looks.iter().any(|l| l.current && l.lines.contains(&line));
                        if drawn && right - px(MENU_W + MENU_GAP) - copy_w >= b.left {
                            let at = point(right - px(MENU_W), y);
                            b.menu = Some(Bounds::new(at, size(px(MENU_W), px(COPY_H))));
                            right -= px(MENU_W + MENU_GAP);
                        }
                        let x = right - copy_w;
                        // In a pane too narrow for it, no button: one
                        // sticking out of the block would be cut off.
                        b.button = (x >= b.left)
                            .then(|| Bounds::new(point(x, y), size(copy_w, px(COPY_H))));
                    }
                }
                for b in &code_boxes {
                    let Some(r) = b.button else { continue };
                    let copied = e.code_copied.as_ref().is_some_and(|c| c.0 == b.block.start);
                    let hover = e.view.code_hover.filter(|h| h.0 == b.block.start);
                    if hover.is_none() && !copied {
                        continue;
                    }
                    let label = if copied { "Copied" } else { "Copy" };
                    let menu = b.menu.map(|m| (m, CodeHit::Menu, "\u{25BE}"));
                    for (r, hit, label) in [(r, CodeHit::Copy, label)].into_iter().chain(menu) {
                        let hot = hover.is_some_and(|h| h.1 == hit);
                        let ink = if hot { pal().text } else { pal().muted };
                        let shaped = shape_small(label, ink, window);
                        let x = r.left() + (r.size.width - shaped.width) / 2.;
                        let bg = if hot {
                            pal().surface_hover
                        } else {
                            pal().surface
                        };
                        buttons.push((
                            quad(r, px(4.), bg, px(1.), pal().border, BorderStyle::Solid),
                            (point(x, r.top()), r.size.height, shaped, None),
                        ));
                    }
                }
                // A tint in view keeps fading: the next frame repaints it.
                if tint_shown {
                    window.request_animation_frame();
                }
                // Grips and `+` buttons for the table under the pointer or
                // holding the caret, and where a dragged grip would drop.
                for b in &mut boxes {
                    let dragged = e
                        .view
                        .grip_drag
                        .as_ref()
                        .filter(|g| g.lines_start == b.lines.start);
                    b.place_bar(bounds.bottom());
                    if let Some(bar) = &b.bar {
                        let hot = e
                            .table_bar_drag
                            .is_some_and(|d| d.view == view_id && d.span_start == b.span_start);
                        over.push(quad(
                            bar.thumb,
                            px(TABLE_BAR_H / 2.),
                            if hot { pal().thumb_hot } else { pal().thumb },
                            px(0.),
                            transparent_black(),
                            BorderStyle::Solid,
                        ));
                    }
                    b.place_chrome();
                    if e.locked() {
                        b.chrome.clear();
                    }
                    // The column grips and the `+` under the table reach onto
                    // the lines above and below, which belong to other blocks:
                    // where they would cover text or a checkbox, they are left
                    // out, neither drawn nor hit.
                    b.chrome.retain(|(ch, r)| {
                        matches!(ch, Chrome::RowGrip(_) | Chrome::AddCol)
                            || !content.iter().any(|c| c.intersects(&r.dilate(px(2.))))
                    });
                    b.shown = b.caret_in
                        || e.view.table_hover == Some(b.lines.start)
                        || dragged.is_some();
                    if !b.shown {
                        continue;
                    }
                    for &(ch, r) in &b.chrome {
                        let hot = e.view.chrome_hover == Some((b.lines.start, ch))
                            || dragged.is_some_and(|g| match (g.axis, ch) {
                                (crate::structure::Axis::Row, Chrome::RowGrip(i))
                                | (crate::structure::Axis::Col, Chrome::ColGrip(i)) => i == g.from,
                                _ => false,
                            });
                        match ch {
                            Chrome::RowGrip(_) | Chrome::ColGrip(_) => quads.push(quad(
                                r,
                                px(2.),
                                if hot { pal().faint } else { pal().border },
                                px(0.),
                                pal().border,
                                BorderStyle::Solid,
                            )),
                            Chrome::AddRow | Chrome::AddCol => {
                                quads.push(quad(
                                    r,
                                    px(3.),
                                    if hot {
                                        pal().surface_hover
                                    } else {
                                        pal().surface
                                    },
                                    px(1.),
                                    pal().border,
                                    BorderStyle::Solid,
                                ));
                                let c = r.center();
                                let ink = if hot { pal().text } else { pal().muted };
                                quads.push(fill(
                                    Bounds::new(
                                        point(c.x - px(4.), c.y - px(1.)),
                                        size(px(8.), px(2.)),
                                    ),
                                    ink,
                                ));
                                quads.push(fill(
                                    Bounds::new(
                                        point(c.x - px(1.), c.y - px(4.)),
                                        size(px(2.), px(8.)),
                                    ),
                                    ink,
                                ));
                            }
                        }
                    }
                    if let Some(g) = dragged.filter(|g| g.to != g.from) {
                        let mark = match g.axis {
                            crate::structure::Axis::Row => {
                                b.rows.iter().find(|r| r.0 == g.to).map(|r| {
                                    let y = if g.to > g.from { r.2 } else { r.1 };
                                    Bounds::from_corners(
                                        point(b.left, y - px(1.)),
                                        point(b.right, y + px(1.)),
                                    )
                                })
                            }
                            crate::structure::Axis::Col => b.cols.get(g.to).map(|c| {
                                let x = if g.to > g.from { c.1 } else { c.0 };
                                Bounds::from_corners(
                                    point(x - px(1.), b.top),
                                    point(x + px(1.), b.bottom),
                                )
                            }),
                        };
                        quads.extend(mark.map(|m| fill(m, pal().caret)));
                    }
                }
                let total = px(g.y_of(n_lines) + 2.0 * PAD);
                // Code the lines drawn asked to have highlighted.
                e.spawn_highlights(cx);
                // Diagrams in view or a view's height from it.
                let (near, _) = painted_range(g, scroll_y - view_h, view_h, n_lines);
                let (_, far) = painted_range(g, scroll_y + view_h, view_h, n_lines);
                e.want_diagrams(near..far, cx.entity_id());
                Prepaint {
                    lines,
                    under,
                    quads,
                    over,
                    buttons,
                    checks,
                    caret,
                    drop_caret,
                    dim,
                    images,
                    layout: CanvasLayout {
                        appearance: crate::appearance::appearance(),
                        bounds,
                        lines: painted,
                        geometry: geometry.clone(),
                        scroll_y,
                        max_scroll,
                        page_lines: ((view_h / line_h).floor() as usize).max(1),
                        tables: boxes,
                        remote_buttons,
                        code_boxes,
                        diagrams,
                        hitbox: hitbox.clone(),
                        text_left,
                        scrollbar: Scrollbar::new(bounds, total, scroll_y, max_scroll),
                    },
                    hitbox,
                }
            })
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut Prepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Share the layout with the mouse handlers.
        let hitbox = prepaint.hitbox.clone();
        let layout = std::mem::replace(
            &mut prepaint.layout,
            CanvasLayout {
                appearance: crate::appearance::appearance(),
                bounds,
                lines: vec![],
                geometry: Rc::new(Geometry::uniform(LINE_H)),
                scroll_y: px(0.),
                max_scroll: px(0.),
                page_lines: 1,
                tables: vec![],
                remote_buttons: vec![],
                code_boxes: vec![],
                diagrams: vec![],
                hitbox,
                text_left: bounds.left(),
                scrollbar: None,
            },
        );
        let scrollbar = layout.scrollbar;
        let view = self.view;
        let focus = self.editor.update(cx, |e, _| {
            e.in_view(view, |e| {
                e.view.layout = Some(layout);
                e.view.focus.clone()
            })
        });
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.paint_quad(fill(bounds, pal().background));
            for q in prepaint.under.drain(..) {
                window.paint_quad(q);
            }
            // A row of a line that doesn't wrap is cut off at its edge.
            let cut = |at: Option<(Pixels, Pixels)>| {
                at.map(|(l, r)| ContentMask {
                    bounds: Bounds::from_corners(point(l, bounds.top()), point(r, bounds.bottom())),
                })
            };
            // Inline code backgrounds go under the selection.
            for (origin, h, line, right) in &prepaint.lines {
                window.with_content_mask(cut(*right), |window| {
                    let _ = line.paint_background(*origin, *h, TextAlign::Left, None, window, cx);
                });
            }
            for q in prepaint.quads.drain(..) {
                window.paint_quad(q);
            }
            for (b, image) in prepaint.images.drain(..) {
                // A frame the atlas can't take is left out; the next
                // paint tries again.
                window
                    .paint_image(b, b, Corners::default(), image, 0, false)
                    .ok();
            }
            for (origin, h, line, right) in &prepaint.lines {
                window.with_content_mask(cut(*right), |window| {
                    let _ = line.paint(*origin, *h, TextAlign::Left, None, window, cx);
                });
            }
            for q in prepaint.over.drain(..) {
                window.paint_quad(q);
            }
            for (q, (origin, h, label, _)) in prepaint.buttons.drain(..) {
                window.paint_quad(q);
                let _ = label.paint(origin, h, TextAlign::Left, None, window, cx);
            }
            for p in prepaint.checks.drain(..) {
                window.paint_path(p, pal().on_link);
            }
            // Over everything but the caret, which stays bright.
            for d in prepaint.dim.drain(..) {
                window.paint_quad(fill(d, pal().focus_veil));
            }
            if let Some(c) = prepaint.caret.take() {
                window.paint_quad(c);
            }
            if let Some(c) = prepaint.drop_caret.take() {
                window.paint_quad(c);
            }
            if let Some(sb) = scrollbar {
                let dragging = self
                    .editor
                    .read(cx)
                    .scrollbar_drag
                    .is_some_and(|d| d.view == view);
                window.paint_quad(quad(
                    sb.thumb,
                    px(SCROLLBAR_W / 2.),
                    if dragging {
                        pal().thumb_hot
                    } else {
                        pal().thumb
                    },
                    px(0.),
                    transparent_black(),
                    BorderStyle::Solid,
                ));
            }
        });

        let (editor, hitbox) = (self.editor.clone(), prepaint.hitbox.clone());
        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && ev.button == MouseButton::Left
                && hitbox.is_hovered(window)
            {
                editor.update(cx, |e, cx| {
                    // A click in a view makes it the focused one. A view
                    // closed since this frame was drawn takes no clicks.
                    if !e.make_resident(view) {
                        return;
                    }
                    window.focus(&e.view.focus, cx);
                    if e.scrollbar_down(view, ev.position) || e.table_bar_down(view, ev.position) {
                        cx.notify();
                        return;
                    }
                    let plain = ev.click_count == 1 && !ev.modifiers.shift;
                    // A code block's copy button copies its code, in Live
                    // Preview and Reading Mode alike; the caret stays.
                    match e.code_hover_at(ev.position).filter(|_| plain) {
                        Some((start, CodeHit::Copy)) => {
                            e.copy_code_block(start, cx);
                            cx.notify();
                            return;
                        }
                        Some((start, CodeHit::Menu)) => {
                            e.open_diagram_menu(start, ev.position, window, cx);
                            // Or the editor, focused by a click, would take
                            // the keyboard from the menu.
                            window.prevent_default();
                            cx.notify();
                            return;
                        }
                        _ => {}
                    }
                    // In Reading Mode a click follows a link (PRD 4.3);
                    // checkboxes and table chrome are locked.
                    if plain && e.view.mode == crate::live::ViewMode::Reading {
                        let dest = e.char_at_point(ev.position).and_then(|o| e.link_at(o));
                        if let Some(dest) = dest {
                            e.follow_link(&dest, window, cx);
                            cx.notify();
                            return;
                        }
                    }
                    let editable = !e.locked();
                    if plain && editable && !ev.modifiers.secondary(cx) {
                        if let Some((ls, ss, ch)) = e.chrome_at(ev.position) {
                            e.chrome_click(ls, ss, ch, window, cx);
                            cx.notify();
                            return;
                        }
                    }
                    if plain && e.remote_button_at(ev.position) {
                        e.allow_remote(None, cx);
                        cx.notify();
                        // The Workspace's remote images bar goes away.
                        window.refresh();
                        return;
                    }
                    if plain && editable && !ev.modifiers.secondary(cx) {
                        if let Some(r) = e.task_at_point(ev.position) {
                            e.toggle_task(r);
                            cx.notify();
                            return;
                        }
                    }
                    if plain && ev.modifiers.secondary(cx) {
                        let dest = e.char_at_point(ev.position).and_then(|o| e.link_at(o));
                        if let Some(dest) = dest {
                            e.follow_link(&dest, window, cx);
                            cx.notify();
                            return;
                        }
                    }
                    // A click on a Diagram reveals its source, which moves
                    // what is under the pointer: no drag selects from there.
                    e.view.dragging = e.view.mode == crate::live::ViewMode::Reading
                        || !e.on_hidden_diagram(ev.position);
                    e.click(ev.position, ev.click_count, ev.modifiers.shift);
                    // A drag from a cell to another selects cells, to
                    // edit; while locked, it selects text to copy.
                    e.view.drag_cell = if plain && editable {
                        e.table_cell_at(ev.position).map(|(ls, ss, r, c)| {
                            crate::structure::DragCell {
                                lines_start: ls,
                                span_start: ss,
                                cell: (r, c),
                                offset: e.view.caret,
                            }
                        })
                    } else {
                        None
                    };
                    cx.notify();
                });
            }
        });
        let editor = self.editor.clone();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            editor.update(cx, |e, cx| {
                e.with_view(view, |e| {
                    // The button may have been released outside the window.
                    if ev.pressed_button != Some(MouseButton::Left) {
                        e.scrollbar_drag = None;
                        e.table_bar_drag = None;
                        e.view.dragging = false;
                        e.view.drag_unit = None;
                        e.view.drag_cell = None;
                        e.view.grip_drag = None;
                        let hover = e.table_hover_at(ev.position);
                        let chrome = e.chrome_at(ev.position).map(|(ls, _, c)| (ls, c));
                        let code = e.code_hover_at(ev.position);
                        if (hover, chrome, code)
                            != (e.view.table_hover, e.view.chrome_hover, e.view.code_hover)
                        {
                            e.view.table_hover = hover;
                            e.view.chrome_hover = chrome;
                            e.view.code_hover = code;
                            cx.notify();
                        }
                    } else if e.scrollbar_drag.is_some_and(|d| d.view == view) {
                        if e.drag_scrollbar(ev.position) {
                            cx.notify();
                        }
                    } else if e.table_bar_drag.is_some_and(|d| d.view == view) {
                        if e.drag_table_bar(ev.position) {
                            cx.notify();
                        }
                    } else if e.view.grip_drag.is_some() {
                        if e.drag_grip(ev.position) {
                            cx.notify();
                        }
                    } else if e.view.dragging {
                        e.drag_to(ev.position);
                        cx.notify();
                    }
                })
            });
        });
        let editor = self.editor.clone();
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                editor.update(cx, |e, cx| {
                    e.with_view(view, |e| {
                        if e.scrollbar_drag.take().is_some() || e.table_bar_drag.take().is_some() {
                            cx.notify();
                        }
                        e.view.dragging = false;
                        e.view.drag_unit = None;
                        e.view.drag_cell = None;
                        if let Some(g) = e.view.grip_drag.take() {
                            e.drop_grip(g, window, cx);
                            cx.notify();
                        }
                    })
                });
            }
        });
        let (editor, hitbox) = (self.editor.clone(), prepaint.hitbox.clone());
        window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                editor.update(cx, |e, cx| {
                    e.with_view(view, |e| {
                        let d = ev.delta.pixel_delta(px(LINE_H));
                        // Sideways, over a wide table, scrolls it. Shift
                        // turns a wheel sideways, on the systems that have
                        // not done so already.
                        let dx = if ev.modifiers.shift && d.x == px(0.) {
                            d.y
                        } else {
                            d.x
                        };
                        if (ev.modifiers.shift || dx.abs() > d.y.abs())
                            && e.wheel_table(ev.position, dx)
                        {
                            e.view.table_hover = None;
                            e.view.chrome_hover = None;
                            cx.notify();
                            return;
                        }
                        let max = e.view.layout.as_ref().map_or(px(0.), |l| l.max_scroll);
                        let next = (e.view.scroll_y - d.y).clamp(px(0.), max);
                        if next != e.view.scroll_y {
                            e.view.scroll_y = next;
                            // The table under the pointer moved with the text;
                            // the next mouse move finds it again.
                            e.view.table_hover = None;
                            e.view.chrome_hover = None;
                            e.view.code_hover = None;
                            cx.notify();
                        }
                    })
                });
            }
        });
    }
}

/// The lines painted at `scroll_y` in a view `view_h` tall: `first..last`.
fn painted_range(g: &Geometry, scroll_y: Pixels, view_h: Pixels, n_lines: usize) -> (usize, usize) {
    let pad = px(PAD);
    let first = g.line_at(f32::from(scroll_y - pad), n_lines);
    let mut last = (g.line_at(f32::from(scroll_y + view_h - pad), n_lines) + 1).min(n_lines);
    // A Diagram's hidden lines come with its header row.
    while last < n_lines && g.hidden(last) {
        last += 1;
    }
    (first, last)
}

/// The Find matches (sorted, disjoint) that reach into `start..end` (with
/// `end` itself if `to_end`), found by binary search: a frame looks them up
/// for every line it draws.
fn finds_over<T>(
    finds: &[(std::ops::Range<usize>, T)],
    start: usize,
    end: usize,
    to_end: bool,
) -> &[(std::ops::Range<usize>, T)] {
    let from = finds.partition_point(|(r, _)| r.end <= start);
    let rest = finds.get(from..).unwrap_or_default();
    let n = rest.partition_point(|(r, _)| r.start < end || (to_end && r.start == end));
    rest.get(..n).unwrap_or_default()
}
