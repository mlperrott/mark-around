//! The document canvas: a custom GPUI `Element` on core GPUI APIs only
//! (ADR-0001). It shapes and paints just the visible lines, so cost does not
//! grow with document length, and handles mouse placement and scrolling.

use crate::geometry::Geometry;
use crate::live::heading_scale;
use crate::preview::{LineView, RunStyle};
use crate::tables::{CellView, RowKind, TableRow};
use crate::{Editor, FONT_FAMILY, FONT_SIZE, LINE_H, PAD};
use gpui_kit::*;
use markaround_syntax::decorate::Alert;
use markaround_table::Align;
use std::ops::Range;
use std::rc::Rc;

/// The proportional font for Live Preview prose. On Linux GPUI maps the
/// system UI font to IBM Plex Sans, which is rarely installed, and the
/// fallback may have no bold or italic faces; so name a common family.
fn prose_family(window: &Window) -> SharedString {
    static FAMILY: std::sync::OnceLock<SharedString> = std::sync::OnceLock::new();
    FAMILY
        .get_or_init(|| {
            const SYSTEM: &str = ".SystemUIFont";
            if !cfg!(target_os = "linux") {
                return SYSTEM.into();
            }
            let names = window.text_system().all_font_names();
            [
                "Noto Sans",
                "Cantarell",
                "Liberation Sans",
                "DejaVu Sans",
                "Ubuntu",
            ]
            .into_iter()
            .find(|c| names.iter().any(|n| n == c))
            .unwrap_or(SYSTEM)
            .into()
        })
        .clone()
}
const TEXT: u32 = 0x1f2328;
const DIM: u32 = 0x8c959f;
const LINK: u32 = 0x0969da;
const QUOTE: u32 = 0x59636e;
const CODE_BG: u32 = 0xeff1f3;
const CODE_BLOCK_BG: u32 = 0xf6f8fa;
const QUOTE_BAR: u32 = 0xd1d9e0;
const RULE: u32 = 0xd1d9e0;
const CHECKBOX_BORDER: u32 = 0x8c959f;
/// Room for one block quote's bar, by which quoted text is indented.
const QUOTE_STEP: f32 = 16.0;
const QUOTE_BAR_W: f32 = 3.0;
const CHECKBOX: f32 = 13.0;
const TABLE_GRID: u32 = 0xd1d9e0;
const TABLE_STRIPE: u32 = 0xf6f8fa;
/// Space between a table cell's border and its text.
const CELL_PAD: f32 = 8.0;
/// The narrowest a table column's text area is drawn.
const MIN_CELL_W: f32 = 16.0;

/// An alert's colour (GitHub's palette).
fn alert_color(kind: Alert) -> u32 {
    match kind {
        Alert::Note => 0x0969da,
        Alert::Tip => 0x1a7f37,
        Alert::Important => 0x8250df,
        Alert::Warning => 0x9a6700,
        Alert::Caution => 0xcf222e,
    }
}

/// How far a line's text is indented to make room for its quote bars.
pub(crate) fn indent(view: &LineView) -> Pixels {
    px(QUOTE_STEP * view.quotes.len() as f32)
}

/// One painted line, kept for hit-testing.
struct PaintedLine {
    line: usize,
    shaped: ShapedLine,
    view: LineView,
    /// Where the text starts, past any quote bars.
    indent: Pixels,
    /// A table row's cells; `shaped` is then empty.
    cells: Vec<PaintedCell>,
}

/// One table cell as painted. Positions are from the left of the text area.
struct PaintedCell {
    /// The column's left edge and width.
    x: Pixels,
    w: Pixels,
    /// Where the cell's text starts (after padding and alignment).
    text_x: Pixels,
    shaped: ShapedLine,
    /// The cell's text in the line view's display.
    disp: Range<usize>,
}

impl PaintedLine {
    /// For a table row: the display offset nearest `x` (from the left of the
    /// text area), in the column under it. None for the delimiter row.
    fn table_index_for_x(&self, x: Pixels) -> Option<usize> {
        let c = self
            .cells
            .iter()
            .find(|c| x < c.x + c.w)
            .or(self.cells.last())?;
        let i = c.shaped.closest_index_for_x(x - c.text_x);
        Some(c.disp.start + i.min(c.disp.len()))
    }

    /// For a table row: the display offset of the character drawn at `x`.
    fn table_char_at(&self, x: Pixels) -> Option<usize> {
        let c = self.cells.iter().find(|c| c.x <= x && x < c.x + c.w)?;
        // Padding and alignment space before the text is no character.
        if x < c.text_x {
            return None;
        }
        let i = c.shaped.index_for_x(x - c.text_x)?;
        Some(c.disp.start + i).filter(|&d| d < c.disp.end)
    }
}

/// What the last paint produced, kept for mouse hit-testing. It is dropped
/// whenever the text changes, because it no longer matches the buffer.
pub(crate) struct CanvasLayout {
    bounds: Bounds<Pixels>,
    lines: Vec<PaintedLine>,
    /// The geometry these lines were painted with. Moving the caret into or
    /// out of a table changes the current one; hit-tests use this.
    geometry: Rc<Geometry>,
    /// The scroll offset these lines were painted at.
    scroll_y: Pixels,
    max_scroll: Pixels,
    /// Whole lines that fit in the viewport (for Page Up/Down).
    pub(crate) page_lines: usize,
}

pub(crate) struct EditorCanvas {
    editor: Entity<Editor>,
}

impl EditorCanvas {
    pub fn new(editor: Entity<Editor>) -> Self {
        Self { editor }
    }
}

/// Shape a line view: fonts, weights and colours from its runs, at its
/// heading's size.
pub(crate) fn shape(view: &LineView, window: &Window) -> ShapedLine {
    let size = px(FONT_SIZE * heading_scale(view.heading));
    shape_runs(&view.display, &view.runs, view.prose, size, window)
}

/// Shape one table cell's text from its line's view. Header cells are bold.
fn shape_cell(view: &LineView, cell: &CellView, header: bool, window: &Window) -> ShapedLine {
    let text = view.display.get(cell.disp.clone()).unwrap_or("");
    let mut runs = view.runs_in(cell.disp.clone());
    if header {
        runs.iter_mut().for_each(|r| r.1.bold = true);
    }
    shape_runs(text, &runs, true, px(FONT_SIZE), window)
}

/// What shaping a table row's cells reads, as a key for their widths.
/// Away from the caret, a row's view follows from its line's text and
/// whether it is the header (bold), so those are hashed without building
/// the view. (Like `TableModel::key`, this assumes the rest of the Document
/// doesn't change how a row is drawn; a link reference definition added
/// elsewhere can, until the row is next edited.) The caret's line may reveal syntax and draw its cell up to the
/// caret (`Editor::table_row`), so its view itself is hashed: its cells'
/// text and runs.
fn row_key(e: &mut Editor, line: usize, t: &TableRow) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let header = line == t.lines.start;
    if t.caret_line == Some(line) {
        let v = e.line_view(line);
        (true, header).hash(&mut h);
        for c in v.table.iter().flat_map(|t| &t.cells) {
            (v.display.get(c.disp.clone()), v.runs_in(c.disp.clone())).hash(&mut h);
        }
    } else {
        (false, header, e.buffer.line_text(line)).hash(&mut h);
    }
    h.finish()
}

/// One table row's cell widths, measured once per `row_key`.
fn row_widths(e: &mut Editor, line: usize, t: &TableRow, window: &Window) -> Rc<Vec<f32>> {
    let key = row_key(e, line, t);
    if let Some(w) = e.live.row_widths.get(&key) {
        return w.clone();
    }
    #[cfg(test)]
    {
        e.live.rows_measured += 1;
    }
    let v = e.line_view(line);
    let w: Vec<f32> = match &v.table {
        Some(r) => r
            .cells
            .iter()
            .map(|c| f32::from(shape_cell(&v, c, r.kind == RowKind::Header, window).width).ceil())
            .collect(),
        None => vec![],
    };
    let w = Rc::new(w);
    e.live.keep_row_widths(key, Rc::clone(&w));
    w
}

/// The widths of a table's columns, padding included: the widest of its
/// rows' cells. Kept by the table's content and the caret line's
/// `row_key`; on a miss (an edit), only rows not measured before are
/// shaped (`row_widths`), so typing in a cell re-measures its row alone.
fn table_columns(e: &mut Editor, row: &TableRow, window: &Window) -> Rc<Vec<f32>> {
    let key = match row.caret_line {
        Some(l) => {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (row.key, l, row_key(e, l, row)).hash(&mut h);
            h.finish()
        }
        None => row.key,
    };
    if let Some(w) = e.live.col_widths.get(&key) {
        return w.clone();
    }
    // Not `row.cells`: the row asking may be the delimiter row.
    let mut w = vec![MIN_CELL_W; row.cols];
    for line in row.lines.clone() {
        // The delimiter row has no cells to measure.
        if line == row.lines.start + 1 {
            continue;
        }
        for (slot, &x) in w.iter_mut().zip(row_widths(e, line, row, window).iter()) {
            *slot = slot.max(x);
        }
    }
    let w = Rc::new(w.into_iter().map(|x| x + 2.0 * CELL_PAD).collect());
    e.live.keep_widths(key, Rc::clone(&w));
    w
}

/// Where a cell's text starts, from its column's left edge.
fn cell_text_x(cell: &CellView, w: Pixels, shaped: &ShapedLine) -> Pixels {
    let free = (w - px(2. * CELL_PAD) - shaped.width).max(px(0.));
    px(CELL_PAD)
        + match cell.align {
            Align::Right => free,
            Align::Center => free / 2.,
            Align::Left | Align::None => px(0.),
        }
}

/// The x of byte `offset` on a table row drawn as a grid, from the left of
/// the text area: in the cell whose text holds it, else in the caret's
/// cell when the caret is on the row. None off a grid row. For IME placement,
/// which can't wait for the next paint.
pub(crate) fn cell_x(
    e: &mut Editor,
    line: usize,
    offset: usize,
    window: &Window,
) -> Option<Pixels> {
    let view = e.line_view(line);
    let t = view.table.clone()?;
    let cols = table_columns(e, &t, window);
    let start = e.buffer.line_start(line);
    let d = view.disp_of(offset.checked_sub(start)?);
    let caret_col = e
        .cell_cursor()
        .filter(|c| c.line_of_row(c.row) == line)
        .map(|c| c.col);
    // The cell whose text holds the offset (the caret's, if it does), else
    // the caret's cell (the offset may be in whitespace the cell doesn't
    // show).
    let holds = |c: &CellView| c.disp.start <= d && d <= c.disp.end;
    let pick = caret_col
        .filter(|&i| t.cells.get(i).is_some_and(holds))
        .or_else(|| t.cells.iter().position(holds))
        .or(caret_col)?;
    let mut x = px(0.);
    for (i, (c, &w)) in t.cells.iter().zip(cols.iter()).enumerate() {
        if i == pick {
            let shaped = shape_cell(&view, c, t.kind == RowKind::Header, window);
            let local = d.clamp(c.disp.start, c.disp.end) - c.disp.start;
            return Some(x + cell_text_x(c, px(w), &shaped) + shaped.x_for_index(local));
        }
        x += px(w);
    }
    None
}

/// Shape `text` with style `runs` (covering it) at font `size`.
fn shape_runs(
    text: &str,
    runs: &[(usize, RunStyle)],
    prose_text: bool,
    size: Pixels,
    window: &Window,
) -> ShapedLine {
    if text.is_empty() {
        return ShapedLine::default();
    }
    let prose = prose_family(window);
    let runs: Vec<TextRun> = runs
        .iter()
        .map(|&(len, st)| {
            let family: SharedString = if prose_text && !st.code && !st.mono {
                prose.clone()
            } else {
                FONT_FAMILY.into()
            };
            let mut f = font(family);
            if st.bold {
                f = f.bold();
            }
            if st.italic {
                f = f.italic();
            }
            let color = if let Some(kind) = st.alert {
                alert_color(kind)
            } else if st.dim {
                DIM
            } else if st.link {
                LINK
            } else if st.quote {
                QUOTE
            } else {
                TEXT
            };
            TextRun {
                len,
                font: f,
                color: rgb(color).into(),
                background_color: st.code.then(|| rgb(CODE_BG).into()),
                underline: st.link.then(|| UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(rgb(LINK).into()),
                    wavy: false,
                }),
                strikethrough: st.strike.then(|| StrikethroughStyle {
                    thickness: px(1.0),
                    color: None,
                }),
            }
        })
        .collect();
    window
        .text_system()
        .shape_line(text.to_string().into(), size, &runs, None)
}

pub(crate) struct Prepaint {
    lines: Vec<(Point<Pixels>, Pixels, ShapedLine)>,
    /// Row backgrounds (table stripes), under inline code backgrounds.
    under: Vec<PaintQuad>,
    quads: Vec<PaintQuad>,
    /// Check marks in ticked task checkboxes, drawn over the text.
    checks: Vec<Path>,
    caret: Option<PaintQuad>,
    layout: CanvasLayout,
    hitbox: Hitbox,
}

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
        self.editor.update(cx, |e, _| {
            let scroll_before = e.scroll_y;
            let n_lines = e.buffer.len_lines();
            let caret_line = e.buffer.line_of(e.caret);
            let geometry = e.geometry_rc();
            let g = &*geometry;
            let total = px(g.y_of(n_lines) + 2.0 * PAD);
            let (caret_top, caret_h) = (px(g.y_of(caret_line) + PAD), px(g.height(caret_line)));
            let max_scroll = (total - bounds.size.height).max(px(0.));
            e.scroll_y = e.scroll_y.clamp(px(0.), max_scroll);
            // Wait for a real viewport before consuming the request.
            if e.follow_caret && bounds.size.height > px(0.) {
                // Keep a margin, but never more than fits around one line.
                let margin = pad.min(((bounds.size.height - caret_h) / 2.).max(px(0.)));
                if caret_top - margin < e.scroll_y {
                    e.scroll_y = caret_top - margin;
                } else if caret_top + caret_h + margin > e.scroll_y + bounds.size.height {
                    e.scroll_y = caret_top + caret_h + margin - bounds.size.height;
                }
                e.scroll_y = e.scroll_y.clamp(px(0.), max_scroll);
                e.follow_caret = false;
            }
            // Keep the IME candidate window next to the text when it moves.
            if e.marked.is_some() && e.scroll_y != scroll_before {
                window.invalidate_character_coordinates();
            }
            let focused = e.focus.is_focused(window) && active;
            let scroll_y = e.scroll_y;

            let first = g.line_at(f32::from(scroll_y - pad), n_lines);
            let last = (g.line_at(f32::from(scroll_y + bounds.size.height - pad), n_lines) + 1)
                .min(n_lines);
            let color: Hsla = rgb(TEXT).into();
            let sel_color: Hsla = rgba(0x2563eb55).into();
            let sel = e.sel();
            let marked = e.marked.clone();
            // The caret's cell, when it is in a table drawn as a grid.
            let cell_cursor = e.cell_cursor().map(|c| (c.line_of_row(c.row), c.col));

            let mut lines = vec![];
            let mut quads = vec![];
            let mut under = vec![];
            let mut checks = vec![];
            let mut painted = vec![];
            let mut caret = None;
            for line in first..last {
                let (top, h) = (g.y_of(line), px(g.height(line)));
                let view = e.line_view(line);
                if let Some(t) = &view.table {
                    let top = bounds.top() + pad + px(top) - scroll_y;
                    let cols = table_columns(e, t, window);
                    let cells = table_quads(
                        t, &view, &cols, bounds, top, h, window, &mut under, &mut quads,
                    );
                    for c in &cells {
                        let at = point(bounds.left() + pad + c.text_x, top);
                        lines.push((at, h, c.shaped.clone()));
                    }
                    // The caret, and a selection or composition, are inside
                    // the caret's cell: anything wider shows the table raw.
                    let here = cell_cursor.filter(|(l, _)| *l == line);
                    if let Some(c) = here.and_then(|(_, col)| cells.get(col)) {
                        let start = e.buffer.line_start(line);
                        let x_of = |o: usize| {
                            let d = view.disp_of(o.saturating_sub(start));
                            let left = bounds.left() + pad + c.text_x;
                            left + c
                                .shaped
                                .x_for_index(d.clamp(c.disp.start, c.disp.end) - c.disp.start)
                        };
                        if !sel.is_empty() {
                            quads.push(fill(
                                Bounds::from_corners(
                                    point(x_of(sel.start), top),
                                    point(x_of(sel.end), top + h),
                                ),
                                sel_color,
                            ));
                        }
                        if let Some(m) = &marked {
                            let (a, b) = (x_of(m.start), x_of(m.end));
                            quads.push(fill(
                                Bounds::from_corners(
                                    point(a, top + h - px(3.0)),
                                    point(b.max(a + px(1.0)), top + h - px(2.0)),
                                ),
                                color,
                            ));
                        }
                        if focused {
                            caret = Some(fill(
                                Bounds::new(point(x_of(e.caret), top), size(px(2.0), h)),
                                rgb(0x2563eb),
                            ));
                        }
                    }
                    painted.push(PaintedLine {
                        line,
                        shaped: ShapedLine::default(),
                        view,
                        indent: px(0.),
                        cells,
                    });
                    continue;
                }
                let sl = shape(&view, window);
                let indent = indent(&view);
                let origin = point(
                    bounds.left() + pad + indent,
                    bounds.top() + pad + px(top) - scroll_y,
                );
                let start = e.buffer.line_start(line);
                let end = e.buffer.line_end(line);
                let x_of = |o: usize| sl.x_for_index(view.disp_of(o.clamp(start, end) - start));
                let right = bounds.right() - pad;
                if view.code_block && right > origin.x - px(6.0) {
                    quads.push(fill(
                        Bounds::from_corners(
                            point(origin.x - px(6.0), origin.y),
                            point(right, origin.y + h),
                        ),
                        rgb(CODE_BLOCK_BG),
                    ));
                }
                block_quads(&view, &sl, bounds, origin, h, &mut quads, &mut checks);
                // Selection: the part of this line inside the selection, plus
                // a stub when the line break itself is selected.
                if sel.start < sel.end && sel.start <= end && sel.end > start {
                    let (x0, mut x1) = (x_of(sel.start), x_of(sel.end));
                    if sel.end > end {
                        x1 += px(6.0);
                    }
                    let (left, right) = (x0.min(x1), x0.max(x1));
                    quads.push(fill(
                        Bounds::from_corners(
                            point(origin.x + left, origin.y),
                            point(origin.x + right, origin.y + h),
                        ),
                        sel_color,
                    ));
                }
                // IME composition: underline the marked text.
                if let Some(m) = marked.as_ref().filter(|m| m.start < end && m.end > start) {
                    let (a, b) = (x_of(m.start), x_of(m.end));
                    quads.push(fill(
                        Bounds::from_corners(
                            point(origin.x + a, origin.y + h - px(3.0)),
                            point(origin.x + b.max(a + px(1.0)), origin.y + h - px(2.0)),
                        ),
                        color,
                    ));
                }
                if focused && e.caret >= start && e.caret <= end {
                    let x = origin.x + x_of(e.caret);
                    caret = Some(fill(
                        Bounds::new(point(x, origin.y), size(px(2.0), h)),
                        rgb(0x2563eb),
                    ));
                }
                lines.push((origin, h, sl.clone()));
                painted.push(PaintedLine {
                    line,
                    shaped: sl,
                    view,
                    indent,
                    cells: vec![],
                });
            }
            Prepaint {
                lines,
                under,
                quads,
                checks,
                caret,
                layout: CanvasLayout {
                    bounds,
                    lines: painted,
                    geometry: geometry.clone(),
                    scroll_y,
                    max_scroll,
                    page_lines: ((bounds.size.height / line_h).floor() as usize).max(1),
                },
                hitbox,
            }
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
        let layout = std::mem::replace(
            &mut prepaint.layout,
            CanvasLayout {
                bounds,
                lines: vec![],
                geometry: Rc::new(Geometry::uniform(LINE_H)),
                scroll_y: px(0.),
                max_scroll: px(0.),
                page_lines: 1,
            },
        );
        let focus = self.editor.update(cx, |e, _| {
            e.layout = Some(layout);
            e.focus.clone()
        });
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.paint_quad(fill(bounds, rgb(0xffffff)));
            for q in prepaint.under.drain(..) {
                window.paint_quad(q);
            }
            // Inline code backgrounds go under the selection.
            for (origin, h, line) in &prepaint.lines {
                let _ = line.paint_background(*origin, *h, TextAlign::Left, None, window, cx);
            }
            for q in prepaint.quads.drain(..) {
                window.paint_quad(q);
            }
            for (origin, h, line) in &prepaint.lines {
                let _ = line.paint(*origin, *h, TextAlign::Left, None, window, cx);
            }
            for p in prepaint.checks.drain(..) {
                window.paint_path(p, rgb(0xffffff));
            }
            if let Some(c) = prepaint.caret.take() {
                window.paint_quad(c);
            }
        });

        let (editor, hitbox) = (self.editor.clone(), prepaint.hitbox.clone());
        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && ev.button == MouseButton::Left
                && hitbox.is_hovered(window)
            {
                editor.update(cx, |e, cx| {
                    window.focus(&e.focus, cx);
                    let plain = ev.click_count == 1 && !ev.modifiers.shift;
                    if plain && !ev.modifiers.secondary(cx) {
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
                    e.dragging = true;
                    e.click(ev.position, ev.click_count, ev.modifiers.shift);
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
                // The button may have been released outside the window.
                if ev.pressed_button != Some(MouseButton::Left) {
                    e.dragging = false;
                    e.drag_unit = None;
                } else if e.dragging {
                    e.drag_to(ev.position);
                    cx.notify();
                }
            });
        });
        let editor = self.editor.clone();
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                editor.update(cx, |e, _| {
                    e.dragging = false;
                    e.drag_unit = None;
                });
            }
        });
        let (editor, hitbox) = (self.editor.clone(), prepaint.hitbox.clone());
        window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                editor.update(cx, |e, cx| {
                    let max = e.layout.as_ref().map_or(px(0.), |l| l.max_scroll);
                    let next = (e.scroll_y - ev.delta.pixel_delta(px(LINE_H)).y).clamp(px(0.), max);
                    if next != e.scroll_y {
                        e.scroll_y = next;
                        cx.notify();
                    }
                });
            }
        });
    }
}

/// The grid of one table row whose top is at `top`: stripes, borders and
/// the header rule. Returns its cells, shaped and placed.
#[allow(clippy::too_many_arguments)]
fn table_quads(
    t: &TableRow,
    view: &LineView,
    cols: &[f32],
    bounds: Bounds<Pixels>,
    top: Pixels,
    h: Pixels,
    window: &Window,
    under: &mut Vec<PaintQuad>,
    quads: &mut Vec<PaintQuad>,
) -> Vec<PaintedCell> {
    let left = bounds.left() + px(PAD);
    let right = left + px(cols.iter().sum::<f32>());
    let row = |y0: Pixels, y1: Pixels, color: u32| {
        fill(
            Bounds::from_corners(point(left, y0), point(right, y1)),
            rgb(color),
        )
    };
    if t.kind == RowKind::Delimiter {
        quads.push(row(top, top + h, TABLE_GRID));
        return vec![];
    }
    let striped = match t.kind {
        RowKind::Body(i) => i % 2 == 1,
        _ => true,
    };
    if striped {
        under.push(row(top, top + h, TABLE_STRIPE));
    }
    if t.kind == RowKind::Header {
        quads.push(row(top, top + px(1.), TABLE_GRID));
    } else {
        quads.push(row(top + h - px(1.), top + h, TABLE_GRID));
    }
    let mut x = px(0.);
    let mut cells = vec![];
    for (cell, &w) in t.cells.iter().zip(cols) {
        let w = px(w);
        quads.push(fill(
            Bounds::new(point(left + x, top), size(px(1.), h)),
            rgb(TABLE_GRID),
        ));
        let shaped = shape_cell(view, cell, t.kind == RowKind::Header, window);
        cells.push(PaintedCell {
            x,
            w,
            text_x: x + cell_text_x(cell, w, &shaped),
            shaped,
            disp: cell.disp.clone(),
        });
        x += w;
    }
    quads.push(fill(
        Bounds::new(point(left + x - px(1.), top), size(px(1.), h)),
        rgb(TABLE_GRID),
    ));
    cells
}

/// Quote bars, a rule, and task checkboxes for one line whose text is drawn
/// at `origin`.
fn block_quads(
    view: &LineView,
    sl: &ShapedLine,
    bounds: Bounds<Pixels>,
    origin: Point<Pixels>,
    h: Pixels,
    quads: &mut Vec<PaintQuad>,
    checks: &mut Vec<Path>,
) {
    let left = bounds.left() + px(PAD);
    for (i, kind) in view.quotes.iter().enumerate() {
        let x = left + px(QUOTE_STEP * i as f32);
        quads.push(fill(
            Bounds::new(point(x, origin.y), size(px(QUOTE_BAR_W), h)),
            rgb(kind.map_or(QUOTE_BAR, alert_color)),
        ));
    }
    if view.rule && bounds.right() - px(PAD) > origin.x {
        let y = origin.y + h / 2. - px(1.);
        quads.push(fill(
            Bounds::from_corners(
                point(origin.x, y),
                point(bounds.right() - px(PAD), y + px(2.)),
            ),
            rgb(RULE),
        ));
    }
    for t in &view.tasks {
        let (x0, x1) = (sl.x_for_index(t.disp.start), sl.x_for_index(t.disp.end));
        let side = px(CHECKBOX);
        let at = point(origin.x + (x0 + x1 - side) / 2., origin.y + (h - side) / 2.);
        let b = Bounds::new(at, size(side, side));
        quads.push(if t.checked {
            quad(b, px(3.), rgb(LINK), px(0.), rgb(LINK), BorderStyle::Solid)
        } else {
            quad(
                b,
                px(3.),
                rgb(0xffffff),
                px(1.),
                rgb(CHECKBOX_BORDER),
                BorderStyle::Solid,
            )
        });
        if t.checked {
            let mut p = PathBuilder::stroke(px(1.8));
            let s = f32::from(side);
            let pt = |fx: f32, fy: f32| point(at.x + px(s * fx), at.y + px(s * fy));
            p.move_to(pt(0.25, 0.52));
            p.line_to(pt(0.43, 0.70));
            p.line_to(pt(0.76, 0.32));
            if let Ok(path) = p.build() {
                checks.push(path);
            }
        }
    }
}

impl Editor {
    /// The painted line at window position `p`, if one is painted there.
    fn painted_line_at(&mut self, p: Point<Pixels>) -> Option<&PaintedLine> {
        let (top, scroll_y) = {
            let l = self.layout.as_ref()?;
            (l.bounds.top(), l.scroll_y)
        };
        let y = f32::from(p.y - top - px(PAD) + scroll_y);
        let n_lines = self.buffer.len_lines();
        let l = self.layout.as_ref()?;
        let g = &l.geometry;
        if y < 0.0 || y >= g.y_of(n_lines) {
            return None;
        }
        let line = g.line_at(y, n_lines);
        l.lines.iter().find(|pl| pl.line == line)
    }

    /// The `[ ]` of the task checkbox drawn at window position `p`.
    fn task_at_point(&mut self, p: Point<Pixels>) -> Option<std::ops::Range<usize>> {
        let left = self.layout.as_ref()?.bounds.left();
        let pl = self.painted_line_at(p)?;
        let x = p.x - left - px(PAD) - pl.indent;
        let t = pl.view.tasks.iter().find(|t| {
            let (x0, x1) = (
                pl.shaped.x_for_index(t.disp.start),
                pl.shaped.x_for_index(t.disp.end),
            );
            x >= x0 - px(2.) && x <= x1 + px(2.)
        })?;
        let (line, buf) = (pl.line, t.buf.clone());
        let start = self.buffer.line_start(line);
        Some(start + buf.start..start + buf.end)
    }

    /// The offset of the character drawn at window position `p`, or None
    /// off the line's text (padding, quote bars, past its end). Unlike
    /// `offset_at_point`, which places a caret between characters, this
    /// finds the character itself, for following a link.
    fn char_at_point(&mut self, p: Point<Pixels>) -> Option<usize> {
        let left = self.layout.as_ref()?.bounds.left();
        let pl = self.painted_line_at(p)?;
        let x = p.x - left - px(PAD) - pl.indent;
        if x < px(0.) {
            return None;
        }
        let disp = if pl.view.table.is_some() {
            pl.table_char_at(x)?
        } else {
            pl.shaped.index_for_x(x)?
        };
        let buf = pl.view.buf_at(disp)?;
        let line = pl.line;
        Some(self.buffer.line_start(line) + buf)
    }

    /// The column of the table cell painted at window position `p`.
    fn table_col_at_point(&mut self, p: Point<Pixels>) -> Option<usize> {
        let left = self.layout.as_ref()?.bounds.left();
        let pl = self.painted_line_at(p)?;
        let x = p.x - left - px(PAD);
        pl.view.table.as_ref()?;
        let last = pl.cells.len().checked_sub(1)?;
        Some(pl.cells.iter().position(|c| x < c.x + c.w).unwrap_or(last))
    }

    /// Map a window position to a byte offset using the last painted layout.
    /// Always returns a valid char boundary within the current buffer.
    pub(crate) fn offset_at_point(&mut self, p: Point<Pixels>) -> Option<usize> {
        let (top, left, scroll_y) = {
            let l = self.layout.as_ref()?;
            (l.bounds.top(), l.bounds.left(), l.scroll_y)
        };
        let n_lines = self.buffer.len_lines();
        let y = f32::from(p.y - top - px(PAD) + scroll_y);
        if y < 0.0 {
            return Some(0);
        }
        let l = self.layout.as_ref()?;
        let g = &l.geometry;
        let line = g.line_at(y, n_lines);
        if y >= g.y_of(n_lines) {
            return Some(self.buffer.len_bytes());
        }
        let Some(pl) = l.lines.iter().find(|pl| pl.line == line) else {
            // Outside the painted window (dragging past the viewport).
            let before = l.lines.first().is_none_or(|pl| line < pl.line);
            return Some(if before {
                self.buffer.line_start(line)
            } else {
                self.buffer.line_end(line)
            });
        };
        let x = (p.x - left - px(PAD) - pl.indent).max(px(0.));
        let disp = if pl.view.table.is_some() {
            // A click on a cell puts the caret in that cell's text.
            pl.table_index_for_x(x).unwrap_or(0)
        } else {
            pl.shaped.closest_index_for_x(x)
        };
        let mut disp = disp.min(pl.view.display.len());
        while !pl.view.display.is_char_boundary(disp) {
            disp -= 1;
        }
        let text = self.buffer.line_text(line);
        let mut idx = pl.view.buf_of(disp).min(text.len());
        while !text.is_char_boundary(idx) {
            idx -= 1;
        }
        Some(self.buffer.line_start(line) + idx)
    }

    /// A left click: place the caret, or select the word (double click) or
    /// line (triple click) under the pointer.
    fn click(&mut self, p: Point<Pixels>, count: usize, extend: bool) {
        let Some(o) = self.offset_at_point(p) else {
            return;
        };
        self.drag_unit = None;
        let Some(r) = self.unit_at(count, o) else {
            self.move_to(o, extend, false);
            // A click in a missing cell: its offset alone can't name it.
            if !extend && self.caret == o {
                if let Some(col) = self.table_col_at_point(p) {
                    self.live.cell_hint = Some((o, col));
                }
            }
            return;
        };
        self.move_to(r.start, false, false);
        self.move_to(r.end, true, false);
        self.drag_unit = Some((count, r));
    }

    /// The word (count 2) or line (count 3) at `o`.
    fn unit_at(&self, count: usize, o: usize) -> Option<std::ops::Range<usize>> {
        match count {
            2 => Some(self.buffer.word_at(o)),
            3 => Some(self.buffer.line_range(o)),
            _ => None,
        }
    }

    /// Extend the selection to the pointer while dragging.
    pub(crate) fn drag_to(&mut self, p: Point<Pixels>) {
        let Some(o) = self.offset_at_point(p) else {
            return;
        };
        match self.drag_unit.clone() {
            // Union of the first unit and the unit under the pointer, with
            // the caret on the side the pointer is.
            Some((count, first)) => {
                let here = self.unit_at(count, o).unwrap_or(o..o);
                if here.start < first.start {
                    self.move_to(first.end, false, false);
                    self.move_to(here.start, true, false);
                } else {
                    self.move_to(first.start, false, false);
                    self.move_to(here.end.max(first.end), true, false);
                }
            }
            None => self.move_to(o, true, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{Editor, PAD};
    use gpui_kit::{point, px, Pixels, Point, TestAppContext, VisualTestContext, WindowHandle};
    use markaround_text::Buffer;

    fn painted(cx: &mut TestAppContext, text: &str) -> (WindowHandle<Editor>, VisualTestContext) {
        let text = text.to_string();
        let w = cx.add_window(move |_, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(text.as_bytes()).unwrap();
            e.live.reset();
            let end = e.buffer.len_bytes();
            e.move_to(end, false, false);
            e
        });
        let vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
        (w, vcx)
    }

    /// The window point at `dx` past the text start of cell `col` on
    /// `line` (or of the text area, for a line without cells), mid-line.
    fn at(e: &Editor, line: usize, col: Option<usize>, dx: f32) -> Point<Pixels> {
        let l = e.layout.as_ref().expect("painted");
        let pl = l.lines.iter().find(|pl| pl.line == line).expect("line");
        let x = col.map_or(px(0.), |c| pl.cells[c].text_x);
        let g = &l.geometry;
        point(
            l.bounds.left() + px(PAD) + x + px(dx),
            l.bounds.top() + px(PAD + g.y_of(line) + g.height(line) / 2.) - l.scroll_y,
        )
    }

    // Lines: 2 header, 3 delimiter, 4 body (right-aligned second column).
    const DOC: &str = "para\n\n| aa | [bb](https://e.com) |\n|---|---:|\n| 1 | 2 |\n\nend\n";

    #[gpui_kit::test]
    fn clicks_on_a_rendered_table_land_in_the_cell_text(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, DOC);
        let pos = |s: &str| DOC.find(s).unwrap();
        w.update(&mut vcx, |e, _, _| {
            assert!(e.line_view(2).table.is_some());
            let mut hit = |line, col, dx| {
                let p = at(e, line, col, dx);
                e.offset_at_point(p).unwrap()
            };
            // One char into `aa`; into the link text; the padding before a
            // cell's text is its start; past the table, the last cell's end.
            assert_eq!(hit(2, Some(0), 8.4), pos("aa") + 1);
            assert_eq!(hit(2, Some(1), 8.4), pos("bb") + 1);
            assert_eq!(hit(2, Some(1), -4.0), pos("[bb"));
            assert_eq!(hit(4, Some(1), 8.4), pos("2 |") + 1);
            assert_eq!(hit(4, Some(1), 500.0), pos("2 |") + 1);
            assert_eq!(hit(4, Some(0), -100.0), pos("1 |"));
            // The delimiter row: its line start.
            assert_eq!(hit(3, None, 5.0), pos("|---"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_table_first_painted_from_its_delimiter_row_has_its_columns(cx: &mut TestAppContext) {
        // Neon: measuring columns from the delimiter row (no cells) cached
        // zero columns, and the table vanished.
        let doc = format!("{DOC}{}", "line\n".repeat(200));
        let text = doc.clone();
        let w = cx.add_window(move |_, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(text.as_bytes()).unwrap();
            e.live.reset();
            e.move_to(e.buffer.len_bytes(), false, false);
            e.follow_caret = false;
            // The delimiter row (line 3) is the first line on screen.
            e.scroll_y = px(PAD + 3. * crate::LINE_H + 0.5);
            e
        });
        let vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
        w.update(cx, |e, _, _| {
            let l = e.layout.as_ref().unwrap();
            assert_eq!(l.lines.first().map(|pl| pl.line), Some(3));
            let row = l.lines.iter().find(|pl| pl.line == 4).unwrap();
            assert_eq!(row.cells.len(), 2);
            assert!(row.cells.iter().all(|c| c.w > px(0.)));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn links_in_cells_are_found_and_hit_tests_use_the_painted_layout(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, DOC);
        w.update(&mut vcx, |e, _, cx| {
            let p = at(e, 2, Some(1), 4.0);
            let o = e.char_at_point(p).unwrap();
            assert_eq!(e.link_at(o).as_deref(), Some("https://e.com"));
            // Neon: the space before a right-aligned link is not the link.
            assert_eq!(e.char_at_point(at(e, 2, Some(1), -2.0)), None);
            // Past a cell's text is no character.
            assert_eq!(e.char_at_point(at(e, 2, Some(0), 20.0)), None);
            // The click puts the caret in the cell, and the table stays a
            // grid for Cell Edits.
            let p = at(e, 4, Some(0), 8.4);
            e.click(p, 1, false);
            assert_eq!(e.caret, DOC.find("1 |").unwrap() + 1);
            assert!(e.line_view(2).table.is_some());
            // A selection across cells turns it to raw text, and the
            // current geometry changes with it. Until the next paint,
            // hit-tests still read the layout that is on screen.
            e.move_to(DOC.find("2 |").unwrap(), true, false);
            assert!(e.line_view(2).table.is_none());
            assert_eq!(e.offset_at_point(p), Some(DOC.find("1 |").unwrap() + 1));
            cx.notify();
        })
        .unwrap();
        // Painted again, the same point is on the raw line instead.
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| {
            let l = e.layout.as_ref().unwrap();
            assert!(l.lines.iter().all(|pl| pl.cells.is_empty()));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn ime_bounds_on_the_caret_row_are_in_their_own_cell(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, DOC);
        w.update(&mut vcx, |e, _, cx| {
            e.move_to(DOC.find("aa").unwrap(), false, false);
            cx.notify();
        })
        .unwrap();
        vcx.run_until_parked();
        w.update(&mut vcx, |e, window, _| {
            let pl = e
                .layout
                .as_ref()
                .unwrap()
                .lines
                .iter()
                .find(|l| l.line == 4);
            let (one, two) = {
                let pl = pl.unwrap();
                (pl.cells[0].text_x, pl.cells[1].text_x)
            };
            // The caret is in the header's first cell; the body row isn't
            // the caret's row.
            let b = DOC.find("2 |").unwrap();
            assert_eq!(super::cell_x(e, 4, b, window), Some(two));
            let l = e
                .layout
                .as_ref()
                .unwrap()
                .lines
                .iter()
                .find(|l| l.line == 2);
            let link = l.unwrap().cells[1].text_x;
            let at_b = DOC.find("[bb]").unwrap();
            assert_eq!(
                super::cell_x(e, 2, at_b, window),
                Some(link),
                "not the caret's cell"
            );
            assert_eq!(
                super::cell_x(e, 4, DOC.find("1 |").unwrap(), window),
                Some(one)
            );
        })
        .unwrap();
    }

    /// A 1000-row table: typing in a cell re-measures only its row, and the
    /// widths are those of measuring everything.
    #[gpui_kit::test]
    fn an_edit_re_measures_only_its_row(cx: &mut TestAppContext) {
        let mut doc = String::from("| a | b | c | d | e |\n|---|---|---|---|---|\n");
        for i in 0..1000 {
            doc.push_str(&format!(
                "| {i} | **x{i}** | `c` | dd | {} |\n",
                "e".repeat(i % 7)
            ));
        }
        let (w, mut vcx) = painted(cx, &doc);
        w.update(&mut vcx, |e, window, _| {
            let at = doc.find("| 500 |").unwrap() + 5;
            e.move_to(at, false, false);
            let row = |e: &mut Editor| e.line_view(502).table.unwrap();
            let r = row(e);
            super::table_columns(e, &r, window);
            for typed in ["9", "9999999", " "] {
                let before = e.live.rows_measured;
                e.insert(typed, false);
                let r = row(e);
                let fast = super::table_columns(e, &r, window);
                assert!(e.live.rows_measured - before <= 1, "{typed:?}");
                e.live.row_widths.clear();
                e.live.col_widths.clear();
                assert_eq!(super::table_columns(e, &r, window), fast, "{typed:?}");
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_click_in_a_missing_cell_puts_the_caret_there(cx: &mut TestAppContext) {
        let doc = "| a | b |\n|---|---|\n| 1\n\nend\n";
        let (w, mut vcx) = painted(cx, doc);
        w.update(&mut vcx, |e, _, cx| {
            let p = at(e, 2, Some(1), 2.0);
            e.click(p, 1, false);
            let c = e.cell_cursor().unwrap();
            assert_eq!((c.row, c.col), (1, 1));
            e.insert("2", true);
            assert_eq!(e.buffer.text(), "| a | b |\n|---|---|\n| 1| 2 \n\nend\n");
            // A click in a cell that is there needs no help.
            cx.notify();
        })
        .unwrap();
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| {
            let p = at(e, 2, Some(0), 2.0);
            e.click(p, 1, false);
            let c = e.cell_cursor().unwrap();
            assert_eq!((c.row, c.col), (1, 0));
        })
        .unwrap();
    }
}
