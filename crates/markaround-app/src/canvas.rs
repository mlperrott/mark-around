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

/// An alert's colour.
fn alert_color(kind: Alert) -> Rgba {
    let p = pal();
    match kind {
        Alert::Note => p.alert_note,
        Alert::Tip => p.alert_tip,
        Alert::Important => p.alert_important,
        Alert::Warning => p.alert_warning,
        Alert::Caution => p.alert_caution,
    }
}

/// How far a line's text is indented to make room for its quote bars.
pub(crate) fn indent(view: &LineView) -> Pixels {
    px(QUOTE_STEP * view.quotes.len() as f32)
}

/// One painted line, kept for hit-testing.
struct PaintedLine {
    line: usize,
    /// Its text's rows (`wrap.rs`); none for a table row (its cells').
    rows: Rows,
    /// The height of one row.
    row_h: Pixels,
    view: LineView,
    /// The width its rows were wrapped at (`Editor::wrap_width`).
    wrap: Option<Pixels>,
    /// Where the text starts, past any quote bars.
    indent: Pixels,
    /// A table row's cells; `rows` is then empty.
    cells: Vec<PaintedCell>,
    /// How much of a table row's width shows: the rest is scrolled out.
    shows: Pixels,
}

/// One table cell as drawn. Positions are from the left of the text area.
struct PaintedCell {
    /// The column's left edge and width.
    x: Pixels,
    w: Pixels,
    /// The cell's text, in rows; its offsets are from `disp.start`.
    rows: Rows,
    /// Where each row starts, from `x` (after padding and alignment).
    lefts: Vec<Pixels>,
    /// The cell's text in the line view's display.
    disp: Range<usize>,
}

impl PaintedCell {
    /// `cell`'s text wrapped to fit a column `w` wide at `x`.
    fn new(
        view: &LineView,
        cell: &CellView,
        header: bool,
        x: Pixels,
        w: Pixels,
        window: &Window,
    ) -> Self {
        let inner = (w - px(2. * CELL_PAD)).max(px(1.));
        let start = cell.disp.start;
        let pieces = cell_pieces(view, cell)
            .into_iter()
            .map(|p| {
                let at = p.start - start;
                (
                    at,
                    Rows::wrap(shape_piece(view, p, header, window), inner, 0),
                )
            })
            .collect();
        let rows = Rows::join(pieces, cell.disp.len());
        let lefts = rows
            .iter()
            .map(|(_, _, r)| {
                // The space a row broke at hangs past its end.
                let free = (inner - r.x_for_index(r.text.trim_end().len())).max(px(0.));
                px(CELL_PAD)
                    + match cell.align {
                        Align::Right => free,
                        Align::Center => free / 2.,
                        Align::Left | Align::None => px(0.),
                    }
            })
            .collect();
        Self {
            x,
            w,
            rows,
            lefts,
            disp: cell.disp.clone(),
        }
    }

    /// Where row `row`'s text starts.
    fn row_x(&self, row: usize) -> Pixels {
        self.x + self.lefts.get(row).copied().unwrap_or(px(CELL_PAD))
    }

    /// The row and x of display offset `d`, or of the cell's nearest.
    fn position(&self, d: usize) -> (usize, Pixels) {
        let d = d.clamp(self.disp.start, self.disp.end) - self.disp.start;
        let (row, x) = self.rows.position(d);
        (row, self.row_x(row) + x)
    }

    /// The display offset nearest `x` on `row` (or the last row).
    fn closest(&self, row: usize, x: Pixels) -> usize {
        let row = row.min(self.rows.count().saturating_sub(1));
        let i = self.rows.closest_index(row, x - self.row_x(row));
        self.disp.start + i.min(self.disp.len())
    }

    /// What display range `a..b` of the cell's text covers, the cell's top
    /// left being `at`: a box on each of its rows.
    fn boxes(&self, a: usize, b: usize, at: Point<Pixels>) -> Vec<Bounds<Pixels>> {
        let d = |d: usize| d.clamp(self.disp.start, self.disp.end) - self.disp.start;
        self.rows
            .spans(d(a), d(b))
            .into_iter()
            .map(|(row, x0, x1)| {
                let (x, y) = (at.x + self.row_x(row), at.y + px(LINE_H) * row as f32);
                Bounds::from_corners(point(x + x0, y), point(x + x1, y + px(LINE_H)))
            })
            .collect()
    }
}

impl PaintedLine {
    /// How many rows it is drawn in.
    fn row_count(&self) -> usize {
        cells_rows(&self.cells).max(self.rows.count()).max(1)
    }

    /// `x` brought into what shows of a table row: a point beside a table
    /// scrolled sideways is not on a column that is scrolled out.
    fn table_x(&self, x: Pixels) -> Pixels {
        x.min(self.shows - px(1.)).max(px(0.))
    }

    /// For a table row: the display offset nearest `x` (from the left of the
    /// text area) on row `row`, in the column under it. None for the
    /// delimiter row.
    fn table_index_for_x(&self, row: usize, x: Pixels) -> Option<usize> {
        let x = self.table_x(x);
        Some(cell_under(&self.cells, x)?.closest(row, x))
    }

    /// For a table row: the display offset of the character drawn at `x` on
    /// row `row`.
    fn table_char_at(&self, row: usize, x: Pixels) -> Option<usize> {
        if x >= self.shows {
            return None;
        }
        let c = self.cells.iter().find(|c| c.x <= x && x < c.x + c.w)?;
        // Padding and alignment space before the text is no character.
        if row >= c.rows.count() || x < c.row_x(row) {
            return None;
        }
        let i = c.rows.index_for_x(row, x - c.row_x(row))?;
        Some(c.disp.start + i).filter(|&d| d < c.disp.end)
    }
}

/// The cell of a table row in the column under `x`, or the last.
fn cell_under(cells: &[PaintedCell], x: Pixels) -> Option<&PaintedCell> {
    cells.iter().find(|c| x < c.x + c.w).or(cells.last())
}

/// How many rows a table row with `cells` is drawn in: its tallest cell's.
fn cells_rows(cells: &[PaintedCell]) -> usize {
    cells.iter().map(|c| c.rows.count()).max().unwrap_or(0)
}

/// A table's grips and `+` buttons, drawn around it while the pointer is
/// over it or the caret is in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Chrome {
    /// The grip left of a body row: click selects the row, drag moves it.
    RowGrip(usize),
    /// The grip above a column: click selects the column, drag moves it.
    ColGrip(usize),
    /// The `+` under the table, at its middle: append a row.
    AddRow,
    /// The `+` right of the table: append a column.
    AddCol,
}

/// Room around a table that still counts as over it, for its chrome.
const CHROME_MARGIN: f32 = 20.0;
/// The width of the `+` that appends a row.
const ADD_ROW_W: f32 = 32.0;
const AGENT_TINT_ALPHA: f32 = 0.35;

/// A grid table as painted: its painted rows and columns, in window
/// coordinates, and its chrome when shown. Kept for hit-testing.
pub(crate) struct TableBox {
    pub lines: Range<usize>,
    pub span_start: usize,
    pub left: Pixels,
    pub right: Pixels,
    pub top: Pixels,
    pub bottom: Pixels,
    /// (row, top, bottom) of each painted row; row 0 is the header.
    pub rows: Vec<(usize, Pixels, Pixels)>,
    /// (left, right) of each column.
    pub cols: Vec<(Pixels, Pixels)>,
    /// Laid out for every table, so a click that comes before the hover
    /// repaint still lands; painted only while `shown`.
    pub chrome: Vec<(Chrome, Bounds<Pixels>)>,
    pub shown: bool,
    caret_in: bool,
    /// How far the table is scrolled sideways, and can be: 0 when it fits.
    /// `left`, `right` and `cols` are what shows of it.
    scroll_x: Pixels,
    max_x: Pixels,
    /// Its scrollbar, under it, when it can be scrolled.
    bar: Option<Scrollbar>,
}

/// How far each wide table of a view is scrolled sideways. A table is known
/// by its first byte, carried through edits.
#[derive(Debug, Default)]
pub(crate) struct TableScrolls {
    /// The text `at` is in.
    revision: u64,
    at: Vec<(usize, Pixels)>,
}

/// A wide table's scrollbar thumb being dragged: in which view, which table
/// (its first byte), from where, how far it was scrolled then, and how far
/// it scrolls for each pixel the thumb moves.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TableBarDrag {
    pub view: crate::views::ViewId,
    span_start: usize,
    from_x: Pixels,
    scroll_x: Pixels,
    per_px: f32,
}

/// The height of a wide table's scrollbar, and the room it takes under the
/// table, all of which can be pressed.
const TABLE_BAR_H: f32 = 5.0;
const TABLE_BAR_HIT: f32 = 9.0;
/// How near a wide table's edge the caret may get before it scrolls.
const TABLE_MARGIN: f32 = 40.0;
/// The least of a column that must show for it to have a grip.
const GRIP_MIN_W: f32 = 14.0;

impl TableBox {
    /// The table's row count (its lines, less the delimiter row).
    fn row_count(&self) -> usize {
        self.lines.len() - 1
    }

    /// The (row, column) of the cell painted at `p`.
    fn cell_at(&self, p: Point<Pixels>) -> Option<(usize, usize)> {
        if p.x < self.left || p.x >= self.right {
            return None;
        }
        let row = self.rows.iter().find(|r| r.1 <= p.y && p.y < r.2)?.0;
        let col = self.cols.iter().position(|c| p.x < c.1)?;
        Some((row, col))
    }

    /// Where a dragged row or column grip at `p` would drop: the body row
    /// or column under the pointer, or the nearest painted one.
    fn drop_at(&self, axis: crate::structure::Axis, p: Point<Pixels>) -> Option<usize> {
        match axis {
            crate::structure::Axis::Row => {
                let body: Vec<_> = self.rows.iter().filter(|r| r.0 >= 1).collect();
                let hit = body.iter().find(|r| p.y < r.2).or(body.last())?;
                Some(hit.0)
            }
            crate::structure::Axis::Col => {
                // Only where the drop line can be seen: not on a column
                // scrolled out.
                let mut shown = self.cols.iter().enumerate().filter(|(_, c)| c.0 < c.1);
                let last = shown.clone().next_back()?.0;
                Some(shown.find(|(_, c)| p.x < c.1).map_or(last, |c| c.0))
            }
        }
    }

    /// Lay out the scrollbar of a table that can be scrolled sideways:
    /// under it, or at the bottom of the view while its end is below.
    fn place_bar(&mut self, view_bottom: Pixels) {
        if self.max_x <= px(0.) {
            return;
        }
        let w = self.right - self.left;
        let y = self
            .bottom
            .min(view_bottom - px(TABLE_BAR_HIT))
            .max(self.top);
        let track = Bounds::new(point(self.left, y), size(w, px(TABLE_BAR_HIT)));
        let thumb_w = (w * (w / (w + self.max_x))).max(px(THUMB_MIN)).min(w);
        let x = self.left + (w - thumb_w) * (self.scroll_x / self.max_x);
        let thumb = Bounds::new(
            point(x, y + px((TABLE_BAR_HIT - TABLE_BAR_H) / 2.)),
            size(thumb_w, px(TABLE_BAR_H)),
        );
        self.bar = Some(Scrollbar { track, thumb });
    }

    /// Lay out the grips and `+` buttons.
    fn place_chrome(&mut self) {
        let mut chrome = vec![];
        let rows = self.row_count();
        for &(r, y0, y1) in self.rows.iter().filter(|r| r.0 >= 1) {
            let b = Bounds::from_corners(
                point(self.left - px(10.), y0 + px(5.)),
                point(self.left - px(4.), y1 - px(5.)),
            );
            chrome.push((Chrome::RowGrip(r), b));
        }
        if let Some(&(_, top, _)) = self.rows.iter().find(|r| r.0 == 0) {
            let showing = |c: &(usize, &(Pixels, Pixels))| c.1 .1 - c.1 .0 >= px(GRIP_MIN_W);
            for (c, &(x0, x1)) in self.cols.iter().enumerate().filter(showing) {
                let w = (x1 - x0 - px(8.)).clamp(px(6.), px(24.));
                let mid = (x0 + x1) / 2.;
                let b = Bounds::from_corners(
                    point(mid - w / 2., top - px(8.)),
                    point(mid + w / 2., top - px(3.)),
                );
                chrome.push((Chrome::ColGrip(c), b));
            }
        }
        if self.rows.iter().any(|r| r.0 + 1 == rows) {
            // A button, not a bar the width of the table: the line below
            // belongs to another block, which keeps the rest of it.
            let mid = (self.left + self.right) / 2.;
            let w = (self.right - self.left).min(px(ADD_ROW_W));
            let gap = px(if self.bar.is_some() {
                TABLE_BAR_HIT
            } else {
                3.
            });
            let b = Bounds::from_corners(
                point(mid - w / 2., self.bottom + gap),
                point(mid + w / 2., self.bottom + gap + px(12.)),
            );
            chrome.push((Chrome::AddRow, b));
        }
        let b = Bounds::from_corners(
            point(self.right + px(3.), self.top),
            point(self.right + px(15.), self.bottom),
        );
        chrome.push((Chrome::AddCol, b));
        self.chrome = chrome;
    }
}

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

/// The vertical scrollbar as painted: its track along the canvas's right
/// edge, and the thumb in it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Scrollbar {
    pub track: Bounds<Pixels>,
    pub thumb: Bounds<Pixels>,
}

/// The scrollbar's width (it is hit a little wider), its thumb's least
/// height and its colours.
const SCROLLBAR_W: f32 = 6.0;
const SCROLLBAR_HIT: f32 = 12.0;
const THUMB_MIN: f32 = 24.0;

impl Scrollbar {
    /// The scrollbar of a canvas `bounds` scrolled to `scroll_y` of
    /// `max_scroll`, its content `total` tall. None when it all fits.
    fn new(
        bounds: Bounds<Pixels>,
        total: Pixels,
        scroll_y: Pixels,
        max_scroll: Pixels,
    ) -> Option<Self> {
        let view_h = bounds.size.height;
        if max_scroll <= px(0.) || total <= view_h {
            return None;
        }
        let track = Bounds::from_corners(
            point(bounds.right() - px(SCROLLBAR_HIT), bounds.top()),
            bounds.bottom_right(),
        );
        let thumb_h = (view_h * (view_h / total)).max(px(THUMB_MIN)).min(view_h);
        let y = bounds.top() + (view_h - thumb_h) * (scroll_y / max_scroll).clamp(0., 1.);
        let thumb = Bounds::new(
            point(bounds.right() - px(SCROLLBAR_W + 3.), y),
            size(px(SCROLLBAR_W), thumb_h),
        );
        Some(Self { track, thumb })
    }

    /// How far the Document scrolls for the thumb moving `dy`.
    fn scroll_for(&self, dy: Pixels, max_scroll: Pixels) -> Pixels {
        let room = self.track.size.height - self.thumb.size.height;
        if room <= px(0.) {
            return px(0.);
        }
        dy * (max_scroll / room)
    }
}

/// A scrollbar thumb being dragged: in which view, from where, and the
/// scroll offset then.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScrollDrag {
    pub view: crate::views::ViewId,
    from_y: Pixels,
    scroll_y: Pixels,
}

/// Where a view's scroll position is held between frames: the top of the
/// line at the top of the view, as a byte offset, so it holds through
/// edits and through lines above changing height (a resize re-wraps
/// them, painting measures rows that were estimated).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScrollAnchor {
    /// The start of that line, in the text at `revision`.
    offset: usize,
    revision: u64,
    /// The scroll offset less that line's top.
    dy: f32,
    /// The scroll offset the frame ended with: anything since was the
    /// user scrolling.
    scroll_y: Pixels,
    /// The start of the caret's line, if it was in view, and `dy` for it:
    /// an edit at the caret holds that line instead, so what is typed
    /// stays put when it changes the height of the lines above.
    caret: Option<(usize, f32)>,
}

impl ScrollAnchor {
    /// The line to hold still, and the scroll offset less its top. `edited`:
    /// the user is typing, which holds the caret's line if it was in view
    /// and nothing before it was edited. Otherwise (Backspace joined it to
    /// the line above, a table was rewritten, Undo went elsewhere) the top
    /// line is held. None if the edits since are no longer known.
    fn held(&self, e: &Editor, edited: bool) -> Option<(usize, f32)> {
        let b = &e.buffer;
        let shown = |o: usize| e.view.geometry.shown_line(b.line_of(o));
        if let Some((offset, dy)) = self.caret.filter(|_| edited) {
            // Then it is still where the line starts.
            let after = b
                .edits_since(self.revision)
                .is_some_and(|mut edits| edits.all(|(start, _, _)| start >= offset));
            if after && e.view.caret >= offset {
                return Some((shown(offset), dy));
            }
        }
        let mut o = [self.offset];
        let known = self.revision == b.revision() || b.map_offsets_before(self.revision, &mut o);
        (known && o[0] <= b.len_bytes()).then(|| (shown(o[0]), self.dy))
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

/// Shape a line view: fonts, weights and colours from its runs, at its
/// heading's size.
pub(crate) fn shape(view: &LineView, window: &Window) -> ShapedLine {
    let size = px(FONT_SIZE * heading_scale(view.heading));
    shape_runs(&view.display, &view.runs, view.prose, size, window)
}

/// The lines a table cell's text is broken into by `<br>`, in display
/// offsets: at least one.
fn cell_pieces(view: &LineView, cell: &CellView) -> Vec<Range<usize>> {
    let mut out = vec![];
    let mut from = cell.disp.start;
    for &b in view.breaks.iter().filter(|b| cell.disp.contains(b)) {
        out.push(from..b);
        from = b + crate::preview::BREAK_TEXT.len();
    }
    out.push(from.min(cell.disp.end)..cell.disp.end);
    out
}

/// Shape one line of a table cell's text (`cell_pieces`), unwrapped, from
/// its line's view. Header cells are bold.
fn shape_piece(view: &LineView, piece: Range<usize>, header: bool, window: &Window) -> ShapedLine {
    let text = view.display.get(piece.clone()).unwrap_or("");
    let mut runs = view.runs_in(piece);
    if header {
        runs.iter_mut().for_each(|r| r.1.bold = true);
    }
    shape_runs(text, &runs, true, px(FONT_SIZE), window)
}

/// How wide a table cell's text is unwrapped, and the least it wraps to.
fn cell_widths(view: &LineView, cell: &CellView, header: bool, window: &Window) -> (f32, f32) {
    let (mut widest, mut word) = (0f32, 0f32);
    for p in cell_pieces(view, cell) {
        let shaped = shape_piece(view, p, header, window);
        widest = widest.max(f32::from(shaped.width).ceil());
        let glyphs = shaped
            .runs
            .iter()
            .flat_map(|r| r.glyphs.iter().map(|g| (g.index, f32::from(g.position.x))))
            .collect();
        let least = crate::wrap::least_width(&shaped.text, glyphs, f32::from(shaped.width));
        word = word.max(least.ceil());
    }
    (widest, word)
}

/// What shaping a table row's cells reads, as a key for their widths.
/// Away from the caret, a row's view follows from its line's text and
/// whether it is the header (bold), so those are hashed without building
/// the view. (Like `TableModel::key`, this assumes the rest of the Document
/// doesn't change how a row is drawn; a link reference definition added
/// elsewhere can, until the row is next edited.) The caret's line may reveal
/// syntax and draw its cell up to the caret (`Editor::table_row`), so its
/// view itself is hashed: its cells' text and runs.
fn row_key(e: &mut Editor, line: usize, t: &TableRow) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let header = line == t.lines.start;
    if t.caret_line == Some(line) {
        let v = e.line_view(line);
        (true, header).hash(&mut h);
        v.breaks.hash(&mut h);
        for c in v.table.iter().flat_map(|t| &t.cells) {
            (v.display.get(c.disp.clone()), v.runs_in(c.disp.clone())).hash(&mut h);
        }
    } else {
        (false, header, e.buffer.line_text(line)).hash(&mut h);
    }
    h.finish()
}

/// One table row's cell widths, measured once per `row_key`.
fn row_widths(e: &mut Editor, line: usize, t: &TableRow, window: &Window) -> Rc<Vec<(f32, f32)>> {
    let key = row_key(e, line, t);
    if let Some(w) = e.live.row_widths.get(&key) {
        return w.clone();
    }
    #[cfg(test)]
    {
        e.live.rows_measured += 1;
    }
    let v = e.line_view(line);
    let w: Vec<(f32, f32)> = match &v.table {
        Some(r) => r
            .cells
            .iter()
            .map(|c| cell_widths(&v, c, r.kind == RowKind::Header, window))
            .collect(),
        None => vec![],
    };
    let w = Rc::new(w);
    e.live.keep_row_widths(key, Rc::clone(&w));
    w
}

/// The widths of a table's columns, padding included: the widest of its
/// rows' cells, made to fit the text column (`fit_columns`). Kept by the
/// table's content and the caret line's `row_key`, before fitting, so a
/// resize only fits them again; on a miss (an edit), only rows not measured before are shaped
/// (`row_widths`), so typing in a cell re-measures its row alone.
fn table_columns(e: &mut Editor, row: &TableRow, window: &Window) -> Vec<f32> {
    let fit = |w: &[(f32, f32)], avail| crate::wrap::fit_columns(w, 2.0 * CELL_PAD, avail);
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let caret = row.caret_line.map(|l| (l, row_key(e, l, row)));
        (row.key, caret).hash(&mut h);
        h.finish()
    };
    if let Some(w) = e.live.col_widths.get(&key) {
        return fit(w, e.view.column.width);
    }
    // Not `row.cells`: the row asking may be the delimiter row.
    let mut w = vec![(MIN_CELL_W, MIN_CELL_W); row.cols];
    for line in row.lines.clone() {
        // The delimiter row has no cells to measure.
        if line == row.lines.start + 1 {
            continue;
        }
        for (slot, &x) in w.iter_mut().zip(row_widths(e, line, row, window).iter()) {
            *slot = (slot.0.max(x.0), slot.1.max(x.1));
        }
    }
    let fitted = fit(&w, e.view.column.width);
    e.live.keep_widths(key, w);
    fitted
}

/// The cells of grid row `t` (`view` is its line's view), laid out in its
/// table's columns as if the table were not scrolled sideways. None of the
/// delimiter row.
fn lay_out_cells(
    e: &mut Editor,
    view: &LineView,
    t: &TableRow,
    window: &Window,
) -> Vec<PaintedCell> {
    let cols = table_columns(e, t, window);
    let mut x = px(0.);
    let mut out = Vec::with_capacity(t.cells.len());
    for (cell, &w) in t.cells.iter().zip(cols.iter()) {
        let w = px(w);
        let header = t.kind == RowKind::Header;
        out.push(PaintedCell::new(view, cell, header, x, w, window));
        x += w;
    }
    out
}

/// Where byte `offset` on a table row drawn as a grid is: the row of its
/// cell's text, and its x from the left of the text area. In the cell whose
/// text holds it, else in the caret's cell when the caret is on the row.
/// None off a grid row. For IME placement, which can't wait for the next
/// paint.
pub(crate) fn cell_point(
    e: &mut Editor,
    line: usize,
    offset: usize,
    window: &Window,
) -> Option<(usize, Pixels)> {
    let view = e.line_view(line);
    let t = view.table.clone()?;
    let start = e.buffer.line_start(line);
    let d = view.disp_of(offset.checked_sub(start)?);
    let caret_col = e
        .cell_cursor()
        .filter(|c| c.line_of_row(c.row) == line)
        .map(|c| c.col);
    let pick = cell_holding(&t, d, caret_col)?;
    let cells = lay_out_cells(e, &view, &t, window);
    let (row, x) = cells.get(pick)?.position(d);
    Some((row, x - e.table_scroll(&t, window)))
}

/// The cell of `t` whose text holds display offset `d` (the caret's,
/// `caret_col`, if it does), else the caret's cell: the offset may be in
/// whitespace the cell doesn't show.
fn cell_holding(t: &TableRow, d: usize, caret_col: Option<usize>) -> Option<usize> {
    let holds = |c: &CellView| c.disp.start <= d && d <= c.disp.end;
    caret_col
        .filter(|&i| t.cells.get(i).is_some_and(holds))
        .or_else(|| t.cells.iter().position(holds))
        .or(caret_col)
}

/// The display offset nearest `x` (from the left of the text area) on row
/// `row` of a table row drawn as a grid, in the column under it: as
/// `PaintedLine::table_index_for_x`, but shaped and measured now, for a
/// row that is not painted (Page Down to a row off screen). None off a
/// grid row and on the delimiter row.
pub(crate) fn cell_index_for_x(
    e: &mut Editor,
    line: usize,
    row: usize,
    x: Pixels,
    window: &Window,
) -> Option<usize> {
    let view = e.line_view(line);
    let t = view.table.clone()?;
    let x = x + e.table_scroll(&t, window);
    let cells = lay_out_cells(e, &view, &t, window);
    Some(cell_under(&cells, x)?.closest(row, x))
}

/// The colour of text drawn in style `st`, in the Appearance drawn now.
fn run_color(st: RunStyle) -> Rgba {
    if st.image {
        pal().quote_text
    } else if let Some(kind) = st.alert {
        alert_color(kind)
    } else if st.dim {
        pal().faint
    } else if st.link {
        pal().link
    } else if let Some(role) = st.syntax {
        pal().syntax.of(role)
    } else if st.quote {
        pal().quote_text
    } else {
        pal().text
    }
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
    let code = code_family(window.text_system());
    let runs: Vec<TextRun> = runs
        .iter()
        .map(|&(len, st)| {
            let family: SharedString = if prose_text && !st.code && !st.mono {
                prose.clone()
            } else {
                code.clone()
            };
            let mut f = font(family);
            if st.bold {
                f = f.bold();
            }
            if st.italic {
                f = f.italic();
            }
            let color = run_color(st);
            TextRun {
                len,
                font: f,
                color: color.into(),
                background_color: if st.code {
                    Some(pal().code_bg.into())
                } else if st.image {
                    Some(pal().chip_bg.into())
                } else {
                    None
                },
                underline: st.link.then(|| UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(pal().link.into()),
                    wavy: false,
                }),
                strikethrough: st.strike.then(|| StrikethroughStyle {
                    thickness: px(1.0),
                    color: None,
                }),
            }
        })
        .collect();
    if !text.contains('\t') {
        return window
            .text_system()
            .shape_line(text.to_string().into(), size, &runs, None);
    }
    // A tab is shaped as a space (one byte, as the tab is, so every offset
    // maps as before), then widened to the next tab stop: a proportional
    // font draws a raw tab with no width. The file's bytes are untouched.
    let ts = window.text_system();
    let mut shaped = ts.shape_line(text.replace('\t', " ").into(), size, &runs, None);
    let code = ts.resolve_font(&font(code));
    let column = ts.advance(code, size, ' ').map_or(size * 0.6, |a| a.width);
    let tabs: Vec<usize> = text.match_indices('\t').map(|(i, _)| i).collect();
    let layout: &mut std::sync::Arc<LineLayout> = &mut shaped;
    *layout = std::sync::Arc::new(with_tab_stops(layout, &tabs, column * TAB_COLUMNS));
    shaped.text = text.to_string().into();
    shaped
}

/// Columns between tab stops: CommonMark's tab stop (spec 2.2), in the
/// code font's columns so Source Mode lines up as a plain-text editor's.
const TAB_COLUMNS: f32 = 4.0;

/// `layout` with the glyph at each byte of `tabs` (ascending, each shaped
/// as one glyph) widened to reach the next multiple of `stop` about a
/// column on at least (a monospace editor's tab is never narrower than a
/// column; a little under one, so a monospace tab one column short of a
/// stop still goes only to it), and every glyph after it moved along.
/// Only x changes: each glyph keeps its byte index, so offset-to-x and
/// x-to-offset still agree.
///
/// One pass over the glyphs, however many tabs (a tab's start is
/// `x_for_index(t)`, its end `x_for_index(t + 1)`: the first glyph at or
/// past each). Unchanged when the glyphs are not in byte order.
fn with_tab_stops(layout: &LineLayout, tabs: &[usize], stop: Pixels) -> LineLayout {
    let min = f32::from(stop) / TAB_COLUMNS * 0.95;
    let mut shift = px(0.);
    // The next tab not yet widened, and its unshifted start once known.
    let (mut k, mut start): (usize, Option<Pixels>) = (0, None);
    // Widen tab `k`, which ends at unshifted `end`.
    let widen = |shift: &mut Pixels, start: Pixels, end: Pixels| {
        let stops = ((f32::from(start + *shift) + min) / f32::from(stop)).floor() + 1.0;
        *shift += stop * stops - (end + *shift);
    };
    // Glyphs out of byte order (right-to-left text) put a tab's end
    // before its start: the tab stays the space it was shaped as, as
    // `wrap::break_points` leaves such a line unwrapped.
    let mut indices = layout
        .runs
        .iter()
        .flat_map(|r| r.glyphs.iter().map(|g| g.index));
    let ordered = indices.next().is_none_or(|first| {
        indices
            .try_fold(first, |prev, i| (prev <= i).then_some(i))
            .is_some()
    });
    let active = stop > px(0.) && ordered;
    let runs = layout
        .runs
        .iter()
        .map(|run| ShapedRun {
            font_id: run.font_id,
            glyphs: ShapedGlyphs::from_vec(
                run.glyphs
                    .iter()
                    .map(|g| {
                        let mut g = g.clone();
                        while active && k < tabs.len() {
                            let t = tabs[k];
                            if g.index < t {
                                break;
                            }
                            let s = *start.get_or_insert(g.position.x);
                            if g.index == t {
                                break;
                            }
                            widen(&mut shift, s, g.position.x);
                            (k, start) = (k + 1, None);
                        }
                        g.position.x += shift;
                        g
                    })
                    .collect(),
            ),
        })
        .collect();
    // Tabs with nothing after them end at the line's end.
    if active {
        for _ in k..tabs.len() {
            let s = start.take().unwrap_or(layout.width);
            widen(&mut shift, s, layout.width);
        }
    }
    LineLayout {
        font_size: layout.font_size,
        width: layout.width + shift,
        ascent: layout.ascent,
        descent: layout.descent,
        runs,
        len: layout.len,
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

/// Cut `quads` off at `right`: nothing of them is drawn past it.
fn clip_right(quads: &mut [PaintQuad], right: Pixels) {
    for q in quads {
        let b = &mut q.bounds;
        if b.right() > right {
            b.size.width = (right - b.left()).max(px(0.));
        }
    }
}

/// Cut `quads` off at `left`: nothing of them is drawn before it.
fn clip_left(quads: &mut [PaintQuad], left: Pixels) {
    for q in quads {
        let b = &mut q.bounds;
        if b.left() < left {
            b.size.width = (b.right() - left).max(px(0.));
            b.origin.x = left;
        }
    }
}

/// The same as [`cut_fade`] over the first stretch, from `left`, of a table
/// scrolled sideways.
fn cut_fade_left(left: Pixels, top: Pixels, h: Pixels, bg: Rgba) -> PaintQuad {
    let solid: Hsla = bg.into();
    let clear = Hsla { a: 0., ..solid };
    fill(
        Bounds::from_corners(point(left, top), point(left + px(28.), top + h)),
        linear_gradient(
            90.,
            linear_color_stop(solid, 0.),
            linear_color_stop(clear, 1.),
        ),
    )
}

/// A fade over the last stretch of a line cut off at `right`, so it
/// shows there is more.
fn cut_fade(right: Pixels, top: Pixels, h: Pixels, bg: Rgba) -> PaintQuad {
    let solid: Hsla = bg.into();
    let clear = Hsla { a: 0., ..solid };
    fill(
        Bounds::from_corners(point(right - px(28.), top), point(right, top + h)),
        linear_gradient(
            90.,
            linear_color_stop(clear, 0.),
            linear_color_stop(solid, 1.),
        ),
    )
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

/// Padding on each side of a chip's text.
const CHIP_PAD: f32 = 10.0;

/// A chip at `at` for text `text_w` wide, no wider than the column
/// (`col_w`): its box, and where its text is cut off (its inner right
/// edge, never left of its border) when the text is too long to fit.
fn chip_bounds(
    at: Point<Pixels>,
    text_w: Pixels,
    col_w: Pixels,
) -> (Bounds<Pixels>, Option<Pixels>) {
    let want = text_w + px(2. * CHIP_PAD);
    let b = Bounds::new(at, size(want.min(col_w), px(crate::images::CHIP_H)));
    let inner = b.left() + px(1.);
    (
        b,
        (want > col_w).then(|| (b.right() - px(CHIP_PAD)).max(inner)),
    )
}

/// The fade over chip `b`'s text where it is cut off at `cut`, inside the
/// chip's border, which stays drawn: narrower than usual in a narrow
/// chip, and none when there is no room.
fn chip_fade(b: Bounds<Pixels>, cut: Pixels, bg: Rgba) -> Option<PaintQuad> {
    let mut q = cut_fade(cut, b.top() + px(1.), b.size.height - px(2.), bg);
    let inner = b.left() + px(1.);
    if q.bounds.left() < inner {
        q.bounds = Bounds::from_corners(point(inner, q.bounds.top()), q.bounds.bottom_right());
    }
    (q.bounds.right() > q.bounds.left()).then_some(q)
}

/// Draw what is under a Diagram's line, as `d` says: its picture and why
/// its source can't be drawn, in `at`, the block's background there. The
/// block's text starts at `left`. `tint` covers a picture that holds a match
/// or is selected.
#[allow(clippy::too_many_arguments)]
fn paint_diagram(
    e: &mut Editor,
    d: &crate::diagrams::DiagramLook,
    at: Bounds<Pixels>,
    left: Pixels,
    tint: Option<Hsla>,
    window: &Window,
    quads: &mut Vec<PaintQuad>,
    lines: &mut Vec<TextRow>,
    over: &mut Vec<PaintQuad>,
    images: &mut Vec<(Bounds<Pixels>, std::sync::Arc<RenderImage>)>,
) {
    use crate::diagrams::{ERROR_H, PAD};
    if d.picture.is_some() {
        let (w, h) = d.size;
        let place = Bounds::new(
            point(left + px(d.x), at.top() + px(PAD)),
            size(px(w), px(h)),
        );
        images.extend(e.diagram_pixels(d).map(|image| (place, image)));
        if d.stale {
            let veil: Hsla = pal().code_block_bg.into();
            over.push(fill(place, veil.opacity(STALE_ALPHA)));
        }
        over.extend(tint.map(|t| fill(place, t)));
    }
    if let Some(why) = &d.error {
        let top = at.top() + px(d.picture_h());
        let strip = Bounds::from_corners(point(at.left(), top), at.bottom_right());
        quads.push(fill(strip, pal().error_chip_bg));
        let shaped = shape_small(why, pal().error, window);
        let cut = (at.right() - px(COPY_PAD)).max(at.left());
        if left + shaped.width > cut {
            over.push(cut_fade(cut, top, px(ERROR_H), pal().error_chip_bg));
        }
        lines.push((
            point(left, top),
            px(ERROR_H),
            shaped,
            Some((at.left(), cut)),
        ));
    }
}

/// Draw block image `b` with its top left at `at`: its pixels, a
/// placeholder its size, or a chip. Returns the bounds of a blocked remote
/// image's placeholder, which loads it when clicked.
#[allow(clippy::too_many_arguments)]
fn block_image(
    e: &mut Editor,
    b: &crate::images::BlockImage,
    at: Point<Pixels>,
    window: &Window,
    quads: &mut Vec<PaintQuad>,
    lines: &mut Vec<TextRow>,
    over: &mut Vec<PaintQuad>,
    images: &mut Vec<(Bounds<Pixels>, std::sync::Arc<RenderImage>)>,
) -> Option<Bounds<Pixels>> {
    use crate::images::{label, Look, CHIP_H};
    let look = e.image_look(&b.src, true);
    let (col_w, scale) = e.view.metrics;
    let (w, h) = look.fit(col_w, scale);
    let r = Bounds::new(at, size(px(w), px(h)));
    // A chip's text in its own colour on `bg`, no wider than the column:
    // a longer text is cut off inside the chip and fades out there.
    let mut chip = |text: &str, color: Rgba, bg: Rgba| {
        let sl = shape_colored(text, color, window);
        let (r, cut) = chip_bounds(at, sl.width, px(col_w));
        over.extend(cut.and_then(|cut| chip_fade(r, cut, bg)));
        lines.push((
            point(at.x + px(CHIP_PAD), at.y),
            px(CHIP_H),
            sl,
            cut.map(|c| (at.x, c)),
        ));
        r
    };
    match look {
        Look::Pixels(image, _) => images.push((r, image)),
        Look::Sized(_) | Look::Loading => quads.push(fill(r, pal().code_block_bg)),
        Look::Failed(why) => {
            let r = chip(
                &format!("{} \u{2014} image {why}", label(b)),
                pal().error,
                pal().error_chip_bg,
            );
            quads.push(quad(
                r,
                px(4.),
                pal().error_chip_bg,
                px(1.),
                pal().error,
                BorderStyle::Solid,
            ));
        }
        Look::Blocked => {
            let r = chip(
                &format!("Remote image: {} \u{2014} Load remote images", label(b)),
                pal().link,
                pal().surface,
            );
            quads.push(quad(
                r,
                px(4.),
                pal().surface,
                px(1.),
                pal().border,
                BorderStyle::Solid,
            ));
            return Some(r);
        }
    }
    None
}

/// `text` in one colour, in the prose font, at the size of a code block's
/// language badge and copy button.
fn shape_small(text: &str, color: Rgba, window: &Window) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: font(prose_family(window)),
        color: color.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text.to_string().into(), px(FONT_SIZE - 2.0), &[run], None)
}

/// `text` in one colour, in the prose font, at chip size.
fn shape_colored(text: &str, color: Rgba, window: &Window) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: font(prose_family(window)),
        color: color.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text.to_string().into(), px(FONT_SIZE - 1.0), &[run], None)
}

/// The grid of one table row whose top is at `top`, from `left` to `right`:
/// stripes, borders and the header rule. Its `cells` are placed from `left`.
#[allow(clippy::too_many_arguments)]
fn table_quads(
    t: &TableRow,
    cells: &[PaintedCell],
    left: Pixels,
    right: Pixels,
    top: Pixels,
    h: Pixels,
    under: &mut Vec<PaintQuad>,
    quads: &mut Vec<PaintQuad>,
) {
    let row = |y0: Pixels, y1: Pixels, color: Rgba| {
        fill(
            Bounds::from_corners(point(left, y0), point(right, y1)),
            color,
        )
    };
    if t.kind == RowKind::Delimiter {
        quads.push(row(top, top + h, pal().table_grid));
        return;
    }
    let striped = match t.kind {
        RowKind::Body(i) => i % 2 == 1,
        _ => true,
    };
    if striped {
        under.push(row(top, top + h, pal().table_stripe));
    }
    if t.kind == RowKind::Header {
        quads.push(row(top, top + px(1.), pal().table_grid));
    } else {
        quads.push(row(top + h - px(1.), top + h, pal().table_grid));
    }
    let mut rule = |x: Pixels| {
        quads.push(fill(
            Bounds::new(point(left + x, top), size(px(1.), h)),
            pal().table_grid,
        ))
    };
    for c in cells {
        rule(c.x);
    }
    if let Some(c) = cells.last() {
        rule(c.x + c.w - px(1.));
    }
}

/// Quote bars, a rule, and task checkboxes for one line whose text is drawn
/// at `origin`, `h` tall in rows `row_h` tall; the text column runs from
/// `left` to `right`.
#[allow(clippy::too_many_arguments)]
fn block_quads(
    view: &LineView,
    rows: &Rows,
    left: Pixels,
    right: Pixels,
    origin: Point<Pixels>,
    h: Pixels,
    row_h: Pixels,
    quads: &mut Vec<PaintQuad>,
    checks: &mut Vec<Path>,
) {
    for (i, kind) in view.quotes.iter().enumerate() {
        let x = left + px(QUOTE_STEP * i as f32);
        quads.push(fill(
            Bounds::new(point(x, origin.y), size(px(QUOTE_BAR_W), h)),
            kind.map_or(pal().quote_bar, alert_color),
        ));
    }
    if view.rule && right > origin.x {
        let y = origin.y + h / 2. - px(1.);
        quads.push(fill(
            Bounds::from_corners(point(origin.x, y), point(right, y + px(2.))),
            pal().rule,
        ));
    }
    for t in &view.tasks {
        let ((r, x0), (_, x1)) = (rows.position(t.disp.start), rows.position(t.disp.end));
        let side = px(CHECKBOX);
        let y = origin.y + row_h * r as f32;
        let at = point(origin.x + (x0 + x1 - side) / 2., y + (row_h - side) / 2.);
        let b = Bounds::new(at, size(side, side));
        quads.push(if t.checked {
            quad(
                b,
                px(3.),
                pal().link,
                px(0.),
                pal().link,
                BorderStyle::Solid,
            )
        } else {
            quad(
                b,
                px(3.),
                pal().background,
                px(1.),
                pal().checkbox_border,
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

/// The lines painted at `scroll_y` in a view `view_h` tall: `first..last`.
/// Whether a tint drawn as `q` can be seen in `view`: it has an area, and
/// some of it is inside. Rows of a wrapped line below the view, or text
/// whose syntax is hidden, are on painted lines but show no tint, and must
/// not keep frames coming.
fn tint_shows(q: &Bounds<Pixels>, view: &Bounds<Pixels>) -> bool {
    q.size.width > px(0.) && q.size.height > px(0.) && q.intersects(view)
}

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

impl Editor {
    /// The width `line`'s text wraps at (`view` is its view), or None if it
    /// doesn't wrap: in rendered views, table rows (a grid's cells
    /// wrap by themselves), code blocks and block images' lines are kept
    /// whole.
    pub(crate) fn wrap_width(&mut self, line: usize, view: &LineView) -> Option<Pixels> {
        if view.table.is_some() {
            return None;
        }
        if self.view.mode.rendered()
            && (view.code_block || self.in_table(line) || self.block_image_at(line).is_some())
        {
            return None;
        }
        Some((px(self.view.column.width) - indent(view)).max(px(1.)))
    }

    /// Line `line`, whose view is `view`, shaped and cut into rows.
    pub(crate) fn rows_for(&mut self, line: usize, view: &LineView, window: &Window) -> Rows {
        let shaped = shape(view, window);
        match self.wrap_width(line, view) {
            Some(w) => Rows::wrap(shaped, w, crate::wrap::hang_at(&view.display)),
            None => Rows::single(shaped),
        }
    }

    /// `line`'s view and its text shaped as drawn: in rows, or in cells
    /// for a table row drawn as a grid.
    fn shape_line(&mut self, line: usize, window: &Window) -> (LineView, Rows, Vec<PaintedCell>) {
        let view = self.line_view(line);
        match view.table.clone() {
            Some(t) => {
                let cells = lay_out_cells(self, &view, &t, window);
                (view, Rows::default(), cells)
            }
            None => {
                let rows = self.rows_for(line, &view, window);
                (view, rows, vec![])
            }
        }
    }

    /// Shape `line` for this frame (once) and set its row count in the
    /// geometry: for a table row drawn as a grid, its tallest cell's.
    fn measure(&mut self, line: usize, window: &Window, frame: &mut Frame) {
        if frame.contains_key(&line) || self.view.geometry.hidden(line) {
            return;
        }
        let shaped = self.shape_line(line, window);
        let n = cells_rows(&shaped.2).max(shaped.1.count()).max(1);
        if self.view.geometry.rows(line) != n {
            Rc::make_mut(&mut self.view.geometry).set_rows(line, n);
        }
        frame.insert(line, shaped);
    }

    /// How wide the table of grid row `t` is, how far it can be scrolled
    /// sideways (0 when it fits the text column), and how far it is.
    fn table_extent(&mut self, t: &TableRow, window: &Window) -> (Pixels, Pixels, Pixels) {
        let total: f32 = table_columns(self, t, window).iter().sum();
        let max = px((total - self.view.column.width).max(0.));
        let at = if max > px(0.) {
            self.scrolled_to(self.buffer.line_start(t.lines.start))
                .min(max)
        } else {
            px(0.)
        };
        (px(total), max, at)
    }

    /// How far it is scrolled.
    fn table_scroll(&mut self, t: &TableRow, window: &Window) -> Pixels {
        self.table_extent(t, window).2
    }

    /// How far the table starting at byte `start` was last scrolled, which
    /// may be further than it now goes. A painted `TableBox` says how far it
    /// was when drawn: several events can come between two paints.
    fn scrolled_to(&mut self, start: usize) -> Pixels {
        self.carry_table_scrolls();
        let at = self.view.table_scrolls.at.iter().find(|s| s.0 == start);
        at.map_or(px(0.), |s| s.1)
    }

    /// Bring `table_scrolls` up to date with the text.
    fn carry_table_scrolls(&mut self) {
        let now = self.buffer.revision();
        let s = &mut self.view.table_scrolls;
        if s.revision == now {
            return;
        }
        if !s.at.is_empty() {
            match self.buffer.edits_since(s.revision) {
                Some(edits) => {
                    for (start, removed, inserted) in edits {
                        s.at.retain_mut(|(at, _)| {
                            if *at >= start + removed && *at > start {
                                *at = *at - removed + inserted;
                                return true;
                            }
                            // Its first byte was replaced: by the table
                            // written anew (an edit of its header, a
                            // Structural Table Edit), which is about as
                            // long, or the table is gone and what comes
                            // after it must not take its place.
                            *at < start || (*at == start && inserted * 2 >= removed)
                        });
                    }
                }
                None => s.at.clear(),
            }
        }
        s.revision = now;
    }

    /// Scroll the table starting at byte `start` sideways to `x`.
    fn scroll_table_to(&mut self, start: usize, x: Pixels) {
        self.carry_table_scrolls();
        let at = &mut self.view.table_scrolls.at;
        at.retain(|s| s.0 != start);
        if x > px(0.) {
            at.push((start, x));
        }
    }

    /// Scroll the caret's table sideways, if it is wide, to bring the caret
    /// on `line`, as measured in `frame`, into view. True if it scrolled.
    fn follow_caret_in_table(&mut self, line: usize, frame: &Frame, window: &Window) -> bool {
        let Some((_, x)) = self.caret_in_cells(line, frame) else {
            return false;
        };
        let Some(t) = frame.get(&line).and_then(|f| f.0.table.as_ref()) else {
            return false;
        };
        let (_, max, was) = self.table_extent(t, window);
        if max <= px(0.) {
            return false;
        }
        let w = px(self.view.column.width);
        let margin = px(TABLE_MARGIN).min(w / 4.);
        let to = was.max(x + margin - w).min(x - margin).clamp(px(0.), max);
        if to == was {
            return false;
        }
        self.scroll_table_to(self.buffer.line_start(t.lines.start), to);
        true
    }

    /// The row and x of the caret on `line`, a grid row measured in
    /// `frame`, before its table is scrolled sideways.
    fn caret_in_cells(&mut self, line: usize, frame: &Frame) -> Option<(usize, Pixels)> {
        let (view, _, cells) = frame.get(&line)?;
        let t = view.table.as_ref()?;
        let d = view.disp_of(self.view.caret.checked_sub(self.buffer.line_start(line))?);
        let col = self
            .cell_cursor()
            .filter(|c| c.line_of_row(c.row) == line)
            .map(|c| c.col);
        Some(cells.get(cell_holding(t, d, col)?)?.position(d))
    }

    /// How many rows the cell in column `col` of grid row `line` is drawn
    /// in; 1 for none.
    pub(crate) fn cell_rows(&mut self, line: usize, col: usize, window: &Window) -> usize {
        let (_, _, cells) = self.shape_line(line, window);
        cells.get(col).map_or(1, |c| c.rows.count())
    }

    /// The document offset nearest `x` on row `row` of the cell in column
    /// `col` of grid row `line`.
    pub(crate) fn cell_offset(
        &mut self,
        line: usize,
        col: usize,
        row: usize,
        x: Pixels,
        window: &Window,
    ) -> Option<usize> {
        let (view, _, cells) = self.shape_line(line, window);
        let x = x + self.table_scroll(view.table.as_ref()?, window);
        let d = cells.get(col)?.closest(row, x);
        Some(self.line_offset(line, view.buf_of(d)))
    }

    /// A wide table's scrollbar, or the table itself, is at `p`.
    fn wide_table_at(&self, p: Point<Pixels>, bar_only: bool) -> Option<&TableBox> {
        let l = self.view.layout.as_ref()?;
        l.tables.iter().find(|b| {
            b.bar.is_some_and(|bar| {
                let over = b.left <= p.x && p.x < b.right && b.top <= p.y && p.y < b.bottom;
                bar.track.contains(&p) || (over && !bar_only)
            })
        })
    }

    /// The wheel turned by `dx` sideways at `p`: scroll the wide table
    /// there. False if there is none.
    fn wheel_table(&mut self, p: Point<Pixels>, dx: Pixels) -> bool {
        let at = self.wide_table_at(p, false);
        let Some((start, max)) = at.map(|b| (b.span_start, b.max_x)) else {
            return false;
        };
        let was = self.scrolled_to(start).min(max);
        self.scroll_table_to(start, (was - dx).clamp(px(0.), max));
        true
    }

    /// A press at `p` on a wide table's scrollbar in view `view`: as
    /// `scrollbar_down` for the Document's.
    fn table_bar_down(&mut self, view: crate::views::ViewId, p: Point<Pixels>) -> bool {
        let Some((b, bar)) = self.wide_table_at(p, true).and_then(|b| Some((b, b.bar?))) else {
            return false;
        };
        let (start, max, w) = (b.span_start, b.max_x, b.right - b.left);
        let scroll_x = self.scrolled_to(start).min(max);
        if bar.thumb.left() <= p.x && p.x < bar.thumb.right() {
            let room = (w - bar.thumb.size.width).max(px(1.));
            self.table_bar_drag = Some(TableBarDrag {
                view,
                span_start: start,
                from_x: p.x,
                scroll_x,
                per_px: max / room,
            });
        } else {
            let page = if p.x < bar.thumb.left() { -w } else { w };
            self.scroll_table_to(start, (scroll_x + page * 0.8).clamp(px(0.), max));
        }
        true
    }

    /// Follow a dragged table scrollbar thumb to `p`. True if it scrolled.
    fn drag_table_bar(&mut self, p: Point<Pixels>) -> bool {
        let Some(d) = self.table_bar_drag else {
            return false;
        };
        let found = self
            .view
            .layout
            .as_ref()
            .and_then(|l| l.tables.iter().find(|b| b.span_start == d.span_start))
            .map(|b| b.max_x);
        let Some(max) = found else {
            return false;
        };
        let to = (d.scroll_x + (p.x - d.from_x) * d.per_px).clamp(px(0.), max);
        let was = self.scrolled_to(d.span_start);
        self.scroll_table_to(d.span_start, to);
        to != was
    }

    /// The furthest a view `view_h` tall scrolls.
    fn max_scroll(&self, view_h: Pixels) -> Pixels {
        let end = self.view.geometry.y_of(self.buffer.len_lines());
        (px(end + 2.0 * PAD) - view_h).max(px(0.))
    }

    /// Some of `line` is in a view `view_h` tall.
    fn line_in_view(&self, line: usize, view_h: Pixels) -> bool {
        let g = &self.view.geometry;
        px(g.y_of(line) + PAD) < self.view.scroll_y + view_h
            && px(g.y_of(line) + g.height(line) + PAD) > self.view.scroll_y
    }

    /// Measure the lines in a view `view_h` tall, holding `keep` (or the
    /// top line, when that is out of view) where it is on screen: lines
    /// above it that change height move the scroll offset with them, as far
    /// as the Document's ends allow. Only these lines are shaped; the rest
    /// keep their estimates, so a resize costs no more in a long Document
    /// than in a short one. Measuring changes heights, which brings other
    /// lines into view: repeat until a pass measures nothing new, so every
    /// line then painted is measured. Each line is measured at most once a
    /// frame, so this ends.
    fn measure_in_view(
        &mut self,
        keep: Option<usize>,
        view_h: Pixels,
        window: &Window,
        frame: &mut Frame,
    ) {
        let n_lines = self.buffer.len_lines();
        let keep = keep.filter(|&l| l < n_lines && self.line_in_view(l, view_h));
        let keep = keep.unwrap_or_else(|| {
            self.view.scroll_y = self.view.scroll_y.clamp(px(0.), self.max_scroll(view_h));
            let y = f32::from(self.view.scroll_y - px(PAD));
            self.view.geometry.line_at(y, n_lines)
        });
        // From the offset as it came, which may be past an end until the
        // lines are measured: each pass clamps afresh.
        let at = px(self.view.geometry.y_of(keep)) - self.view.scroll_y;
        loop {
            let before = frame.len();
            self.view.scroll_y =
                (px(self.view.geometry.y_of(keep)) - at).clamp(px(0.), self.max_scroll(view_h));
            let (first, last) =
                painted_range(&self.view.geometry, self.view.scroll_y, view_h, n_lines);
            for l in first..last {
                self.measure(l, window, frame);
            }
            // Nothing new, so no height changed since the offset was set.
            if frame.len() == before {
                break;
            }
        }
    }

    /// The row the caret is drawn on, on `line`, as measured in `frame`.
    fn caret_row(&mut self, line: usize, frame: &Frame) -> usize {
        if let Some((row, _)) = self.caret_in_cells(line, frame) {
            return row;
        }
        let Some((view, rows, _)) = frame.get(&line).filter(|f| f.1.count() > 0) else {
            return 0;
        };
        let col = self.view.caret.saturating_sub(self.buffer.line_start(line));
        rows.row_of(view.disp_of(col))
    }

    /// Line `line` as this view draws it now: its view and rows. From the
    /// painted layout when that was drawn from the same view at the same
    /// wrap width (the caret moving can reveal syntax before the next
    /// paint); else shaped now, and kept for the next ask (IME queries
    /// come in bursts, after the layout is dropped).
    pub(crate) fn visual_line(&mut self, line: usize, window: &Window) -> (LineView, Rows) {
        let view = self.line_view(line);
        let rows = self.visual_rows(line, &view, window);
        (view, rows)
    }

    /// `line`'s rows, `view` being its current view (`visual_line`).
    fn visual_rows(&mut self, line: usize, view: &LineView, window: &Window) -> Rows {
        let wrap = self.wrap_width(line, view);
        if let Some(r) = self.kept_rows(line, view, wrap) {
            return r.clone();
        }
        let rows = self.rows_for(line, view, window);
        self.view.ime_line = Some((
            view.clone(),
            wrap,
            crate::appearance::appearance(),
            rows.clone(),
        ));
        rows
    }

    /// `line`'s rows as already shaped from `view` at width `wrap`, in the
    /// Appearance drawn now: in the painted layout, or kept by the last
    /// `visual_rows`.
    fn kept_rows(&self, line: usize, view: &LineView, wrap: Option<Pixels>) -> Option<&Rows> {
        let now = crate::appearance::appearance();
        let painted = self
            .view
            .layout
            .as_ref()
            .filter(|l| l.appearance == now)
            .and_then(|l| l.lines.iter().find(|pl| pl.line == line))
            .filter(|pl| pl.view.table.is_none() && pl.view == *view && pl.wrap == wrap)
            .map(|pl| &pl.rows);
        painted.or_else(|| {
            self.view
                .ime_line
                .as_ref()
                .filter(|(v, w, a, _)| v == view && *w == wrap && *a == now)
                .map(|(_, _, _, r)| r)
        })
    }

    /// Byte `offset` on `line`, as drawn: its row, and its x from the left
    /// of the text column.
    pub(crate) fn point_at(
        &mut self,
        line: usize,
        offset: usize,
        window: &Window,
    ) -> (usize, Pixels) {
        // A table row drawn as a grid: in its cell.
        if let Some(p) = cell_point(self, line, offset, window) {
            return p;
        }
        let start = self.buffer.line_start(line);
        let col = offset
            .saturating_sub(start)
            .min(self.buffer.line_end(line) - start);
        let (view, rows) = self.visual_line(line, window);
        let (row, x) = rows.position(view.disp_of(col));
        (row, indent(&view) + x)
    }

    /// How many rows `line` is drawn in: for a table row drawn as a grid,
    /// the cell under `x` (from the text column's left).
    pub(crate) fn row_count(&mut self, line: usize, x: Pixels, window: &Window) -> usize {
        let view = self.line_view(line);
        if let Some(t) = &view.table {
            let x = x + self.table_scroll(t, window);
            let cells = lay_out_cells(self, &view, t, window);
            return cell_under(&cells, x).map_or(1, |c| c.rows.count());
        }
        let wrap = self.wrap_width(line, &view);
        if let Some(r) = self.kept_rows(line, &view, wrap) {
            return r.count().max(1);
        }
        self.visual_rows(line, &view, window).count().max(1)
    }

    /// The caret offset nearest `x` (from the text column's left) on row
    /// `row` of `line`. Always a caret boundary.
    pub(crate) fn offset_in_row(
        &mut self,
        line: usize,
        row: usize,
        x: Pixels,
        window: &Window,
    ) -> usize {
        if self.line_view(line).table.is_some() {
            // A grid row: in the cell under x, as it is now, not as last
            // painted; else (the delimiter row) its start, which settles
            // into its first cell.
            let buf = cell_index_for_x(self, line, row, x, window)
                .map(|d| self.line_view(line).buf_of(d));
            return self.line_offset(line, buf.unwrap_or(0));
        }
        let (view, rows) = self.visual_line(line, window);
        let d = rows.closest_index(row, (x - indent(&view)).max(px(0.)));
        self.line_offset(line, view.buf_of(d))
    }

    /// Where Home (`end` false) or End puts the caret: the start or end of
    /// the caret's row. A row that is not a line's last ends before the
    /// space it broke at, so the caret stays on it. A line's first row
    /// starts at the line's start, hidden syntax and all.
    pub(crate) fn row_edge(&mut self, end: bool, window: &Window) -> usize {
        let line = self.buffer.line_of(self.view.caret);
        if self.line_view(line).table.is_some() {
            return if end {
                self.buffer.line_end(line)
            } else {
                self.buffer.line_start(line)
            };
        }
        let (view, rows) = self.visual_line(line, window);
        let col = self.view.caret - self.buffer.line_start(line);
        let row = rows.row_of(view.disp_of(col));
        if row == 0 && !end {
            // The line's true start: in Live Preview, before any hidden
            // syntax opening it, not inside its token.
            return self.buffer.line_start(line);
        }
        let d = if end {
            rows.row_end(row)
        } else {
            rows.range(row).start
        };
        let buf = view.buf_of(d);
        self.line_offset(line, buf)
    }

    /// The document offset of line offset `buf` on `line`, kept inside the
    /// line and on a character boundary.
    fn line_offset(&self, line: usize, buf: usize) -> usize {
        let text = self.buffer.line_text(line);
        let mut idx = buf.min(text.len());
        while !text.is_char_boundary(idx) {
            idx -= 1;
        }
        self.buffer.line_start(line) + idx
    }

    /// A press at `p` on view `view`'s scrollbar: on the thumb it starts a
    /// drag, elsewhere on the track it scrolls a page that way. False off
    /// the scrollbar.
    fn scrollbar_down(&mut self, view: crate::views::ViewId, p: Point<Pixels>) -> bool {
        let Some((sb, max, view_h)) = self
            .view
            .layout
            .as_ref()
            .and_then(|l| Some((l.scrollbar?, l.max_scroll, l.bounds.size.height)))
        else {
            return false;
        };
        if !sb.track.contains(&p) {
            return false;
        }
        if sb.thumb.top() <= p.y && p.y < sb.thumb.bottom() {
            self.scrollbar_drag = Some(ScrollDrag {
                view,
                from_y: p.y,
                scroll_y: self.view.scroll_y,
            });
        } else {
            let page = (view_h - px(LINE_H)).max(px(LINE_H));
            let to = if p.y < sb.thumb.top() {
                self.view.scroll_y - page
            } else {
                self.view.scroll_y + page
            };
            self.view.scroll_y = to.clamp(px(0.), max);
        }
        true
    }

    /// Follow a dragged scrollbar thumb to `p`. True if the view scrolled.
    fn drag_scrollbar(&mut self, p: Point<Pixels>) -> bool {
        let (Some(d), Some(l)) = (self.scrollbar_drag, self.view.layout.as_ref()) else {
            return false;
        };
        let Some(sb) = l.scrollbar else {
            return false;
        };
        let to =
            (d.scroll_y + sb.scroll_for(p.y - d.from_y, l.max_scroll)).clamp(px(0.), l.max_scroll);
        if to == self.view.scroll_y {
            return false;
        }
        self.view.scroll_y = to;
        true
    }

    /// The painted line whose text is at window position `p`, and the row
    /// there, if one is painted there (not the image under a block image's
    /// text).
    fn painted_line_at(&mut self, p: Point<Pixels>) -> Option<(&PaintedLine, usize)> {
        let (top, scroll_y, g) = {
            let l = self.view.layout.as_ref()?;
            (l.bounds.top(), l.scroll_y, l.geometry.clone())
        };
        let y = f32::from(p.y - top - px(PAD) + scroll_y);
        let n_lines = self.buffer.len_lines();
        if y < 0.0 || y >= g.y_of(n_lines) {
            return None;
        }
        let line = g.line_at(y, n_lines);
        let l = self.view.layout.as_ref()?;
        let pl = l.lines.iter().find(|pl| pl.line == line)?;
        let rows = pl.row_count();
        let into = y - g.y_of(line);
        if into >= f32::from(pl.row_h) * rows as f32 {
            return None;
        }
        let row = ((into / f32::from(pl.row_h)) as usize).min(rows - 1);
        Some((pl, row))
    }

    /// The `[ ]` of the task checkbox drawn at window position `p`.
    fn task_at_point(&mut self, p: Point<Pixels>) -> Option<std::ops::Range<usize>> {
        let left = self.view.layout.as_ref()?.text_left;
        let (pl, row) = self.painted_line_at(p)?;
        let x = p.x - left - pl.indent;
        let t = pl.view.tasks.iter().find(|t| {
            let (r, x0) = pl.rows.position(t.disp.start);
            let (_, x1) = pl.rows.position(t.disp.end);
            r == row && x >= x0 - px(2.) && x <= x1 + px(2.)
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
        let left = self.view.layout.as_ref()?.text_left;
        let (pl, row) = self.painted_line_at(p)?;
        let x = p.x - left - pl.indent;
        if x < px(0.) {
            return None;
        }
        let disp = if pl.view.table.is_some() {
            pl.table_char_at(row, x)?
        } else {
            pl.rows.index_for_x(row, x)?
        };
        let buf = pl.view.buf_at(disp)?;
        let line = pl.line;
        Some(self.buffer.line_start(line) + buf)
    }

    /// The column of the table cell painted at window position `p`.
    fn table_col_at_point(&mut self, p: Point<Pixels>) -> Option<usize> {
        let left = self.view.layout.as_ref()?.text_left;
        let (pl, _) = self.painted_line_at(p)?;
        let x = pl.table_x(p.x - left);
        pl.view.table.as_ref()?;
        let last = pl.cells.len().checked_sub(1)?;
        Some(pl.cells.iter().position(|c| x < c.x + c.w).unwrap_or(last))
    }

    /// Map a window position to a byte offset using the last painted layout.
    /// Always returns a valid char boundary within the current buffer.
    pub(crate) fn offset_at_point(&mut self, p: Point<Pixels>) -> Option<usize> {
        let (top, left, scroll_y) = {
            let l = self.view.layout.as_ref()?;
            (l.bounds.top(), l.text_left, l.scroll_y)
        };
        let n_lines = self.buffer.len_lines();
        let y = f32::from(p.y - top - px(PAD) + scroll_y);
        if y < 0.0 {
            return Some(0);
        }
        let l = self.view.layout.as_ref()?;
        let g = &l.geometry;
        let line = g.line_at(y, n_lines);
        if y >= g.y_of(n_lines) {
            return Some(self.buffer.len_bytes());
        }
        if let Some(d) = l.hidden_diagram(p) {
            // On a picture: the start of its source.
            let first = (d.lines.start + 1).min(n_lines.saturating_sub(1));
            return Some(self.buffer.line_start(first));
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
        let x = (p.x - left - pl.indent).max(px(0.));
        let row = ((y - g.y_of(line)) / f32::from(pl.row_h)) as usize;
        let disp = if pl.view.table.is_some() {
            // A click on a cell puts the caret in that cell's text.
            pl.table_index_for_x(row, x).unwrap_or(0)
        } else {
            // Below the text (a block image): its last row.
            pl.rows
                .closest_index(row.min(pl.rows.count().saturating_sub(1)), x)
        };
        let mut disp = disp.min(pl.view.display.len());
        while !pl.view.display.is_char_boundary(disp) {
            disp -= 1;
        }
        let buf = pl.view.buf_of(disp);
        // Never inside a cluster drawn as one (a flag, an accented letter).
        Some(self.buffer.grapheme_floor(self.line_offset(line, buf)))
    }

    /// The grip or `+` button at window position `p`: (its table's first
    /// line, the table's first byte, which one).
    ///
    /// Chrome is laid out for every table, shown or not, so a click that
    /// beats the hover repaint still lands: any point on it is near its
    /// table, so the pointer is over the table. None of it covers another
    /// block's text (see `prepaint`), so it takes no click meant for that.
    /// A blocked remote image's placeholder is at `p`.
    pub(crate) fn remote_button_at(&self, p: Point<Pixels>) -> bool {
        self.view
            .layout
            .as_ref()
            .is_some_and(|l| l.remote_buttons.iter().any(|b| b.contains(&p)))
    }

    pub(crate) fn chrome_at(&self, p: Point<Pixels>) -> Option<(usize, usize, Chrome)> {
        let l = self.view.layout.as_ref()?;
        l.tables.iter().find_map(|b| {
            b.chrome
                .iter()
                .find(|(_, r)| r.dilate(px(2.)).contains(&p))
                .map(|(c, _)| (b.lines.start, b.span_start, *c))
        })
    }

    /// The fenced code block painted at window position `p`, by its start,
    /// and what of it is there.
    pub(crate) fn code_hover_at(&self, p: Point<Pixels>) -> Option<(usize, CodeHit)> {
        let l = self.view.layout.as_ref()?;
        let b = l.code_boxes.iter().find(|b| b.contains(p))?;
        let on = |r: Option<Bounds<Pixels>>| r.is_some_and(|r| r.contains(&p));
        let hit = if on(b.button) {
            CodeHit::Copy
        } else if on(b.menu) {
            CodeHit::Menu
        } else {
            CodeHit::Block
        };
        Some((b.block.start, hit))
    }

    /// `p` is on a Diagram whose source is hidden.
    fn on_hidden_diagram(&self, p: Point<Pixels>) -> bool {
        self.view
            .layout
            .as_ref()
            .is_some_and(|l| l.hidden_diagram(p).is_some())
    }

    /// The first line of the grid table at or near window position `p`.
    fn table_hover_at(&self, p: Point<Pixels>) -> Option<usize> {
        let l = self.view.layout.as_ref()?;
        let m = px(CHROME_MARGIN);
        l.tables
            .iter()
            .find(|b| {
                b.left - m <= p.x && p.x < b.right + m && b.top - m <= p.y && p.y < b.bottom + m
            })
            .map(|b| b.lines.start)
    }

    /// The grid cell painted at `p`: (its table's first line, the table's
    /// first byte, row, column).
    pub(crate) fn table_cell_at(&self, p: Point<Pixels>) -> Option<(usize, usize, usize, usize)> {
        let l = self.view.layout.as_ref()?;
        l.tables.iter().find_map(|b| {
            let (r, c) = b.cell_at(p)?;
            Some((b.lines.start, b.span_start, r, c))
        })
    }

    /// A click on a grip or `+` button. A grip selects its row or column
    /// and may be dragged; a `+` appends a row or column.
    fn chrome_click(
        &mut self,
        lines_start: usize,
        span_start: usize,
        ch: Chrome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::structure::{Axis, GripDrag, TableCommand};
        let Some(g) = self
            .grid_table_at(span_start)
            .filter(|g| g.lines.start == lines_start)
        else {
            return;
        };
        let (rows, cols) = (g.model.table.rows(), g.model.table.cols());
        let grip = |axis, i| GripDrag {
            lines_start,
            axis,
            from: i,
            to: i,
        };
        match ch {
            Chrome::RowGrip(r) => {
                self.place_in_cell(span_start, (r, 0));
                self.select_cells(span_start, r..r + 1, 0..cols);
                self.view.grip_drag = Some(grip(Axis::Row, r));
            }
            Chrome::ColGrip(c) => {
                self.place_in_cell(span_start, (0, c));
                self.select_cells(span_start, 0..rows, c..c + 1);
                self.view.grip_drag = Some(grip(Axis::Col, c));
            }
            Chrome::AddRow => {
                self.place_in_cell(span_start, (rows - 1, 0));
                self.run_table_command(TableCommand::AppendRow, window, cx);
            }
            Chrome::AddCol => {
                self.place_in_cell(span_start, (0, cols - 1));
                self.run_table_command(TableCommand::AppendColumn, window, cx);
            }
        }
    }

    /// Follow a dragged grip to `p`. True when its drop place changed.
    fn drag_grip(&mut self, p: Point<Pixels>) -> bool {
        let Some(g) = self.view.grip_drag.clone() else {
            return false;
        };
        let to = self
            .view
            .layout
            .as_ref()
            .and_then(|l| l.tables.iter().find(|b| b.lines.start == g.lines_start))
            .and_then(|b| b.drop_at(g.axis, p));
        match to {
            Some(to) if to != g.to => {
                self.view.grip_drag = Some(crate::structure::GripDrag { to, ..g });
                true
            }
            _ => false,
        }
    }

    /// Release a dragged grip: move its row or column where it was dropped.
    fn drop_grip(
        &mut self,
        g: crate::structure::GripDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::structure::{Axis, TableCommand};
        if g.to == g.from {
            return;
        }
        // The command acts on the caret's table: it must be the one the
        // grip was dragged in.
        if self.cell_cursor().map(|c| c.lines.start) != Some(g.lines_start) {
            return;
        }
        let cmd = match g.axis {
            Axis::Row => TableCommand::MoveRow {
                from: g.from,
                to: g.to,
            },
            Axis::Col => TableCommand::MoveColumn {
                from: g.from,
                to: g.to,
            },
        };
        self.run_table_command(cmd, window, cx);
    }

    /// A left click: place the caret, or select the word (double click) or
    /// line (triple click) under the pointer.
    fn click(&mut self, p: Point<Pixels>, count: usize, extend: bool) {
        let Some(o) = self.offset_at_point(p) else {
            return;
        };
        self.view.drag_unit = None;
        let Some(r) = self.unit_at(count, o) else {
            self.move_to(o, extend, false);
            // A click in a missing cell: its offset alone can't name it.
            if !extend && self.view.caret == o {
                if let Some(col) = self.table_col_at_point(p) {
                    self.view.cell_hint = Some((o, col));
                }
            }
            return;
        };
        self.move_to(r.start, false, false);
        self.move_to(r.end, true, false);
        self.view.drag_unit = Some((count, r));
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
        // From one cell to another: a block of cells, not text.
        if let Some(d) = self.view.drag_cell.clone() {
            match self.table_cell_at(p) {
                Some((l, _, r, c)) if l == d.lines_start && (r, c) != d.cell => {
                    if self.view.cell_sel.as_ref().map(|s| s.head) != Some((r, c)) {
                        // The caret follows the head, as with Shift+arrows.
                        self.place_in_cell(d.span_start, (r, c));
                        self.view.cell_sel = Some(crate::structure::CellSel {
                            span_start: d.span_start,
                            lines_start: d.lines_start,
                            anchor: d.cell,
                            head: (r, c),
                        });
                    }
                    return;
                }
                // Back in the cell it started in: select text from where
                // the press was.
                Some((l, ..)) if l == d.lines_start => {
                    if self.view.cell_sel.take().is_some() {
                        self.move_to(d.offset, false, false);
                    }
                }
                // Off the table, the block stays as it is.
                _ if self.view.cell_sel.is_some() => return,
                _ => {}
            }
        }
        let Some(o) = self.offset_at_point(p) else {
            return;
        };
        match self.view.drag_unit.clone() {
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

#[cfg(test)]
mod tests {
    /// The binary search picks exactly the matches the plain filters did.
    #[test]
    fn finds_over_a_line_are_those_reaching_into_it() {
        let finds: Vec<_> = [0..2, 3..5, 5..6, 8..9, 12..15]
            .into_iter()
            .map(|r| (r, ()))
            .collect();
        for start in 0..16 {
            for end in start..16 {
                let got = |to_end| {
                    super::finds_over(&finds, start, end, to_end)
                        .iter()
                        .map(|(r, _)| r.clone())
                        .collect::<Vec<_>>()
                };
                let want = |keep: &dyn Fn(&std::ops::Range<usize>) -> bool| {
                    finds
                        .iter()
                        .map(|(r, _)| r.clone())
                        .filter(|r| keep(r))
                        .collect::<Vec<_>>()
                };
                assert_eq!(got(true), want(&|r| r.start <= end && start < r.end));
                assert_eq!(got(false), want(&|r| r.start < end && r.end > start));
            }
        }
    }

    #[test]
    fn only_a_tint_with_area_in_view_shows() {
        use gpui_kit::{point, px, size, Bounds};
        let view = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.)));
        let at = |x: f32, y: f32, w: f32, h: f32| {
            super::tint_shows(&Bounds::new(point(px(x), px(y)), size(px(w), px(h))), &view)
        };
        assert!(at(10., 10., 20., 22.));
        assert!(at(10., 90., 20., 22.), "partly in view");
        assert!(!at(10., 120., 20., 22.), "a wrapped row below the view");
        assert!(!at(10., -40., 20., 22.), "above it");
        assert!(!at(10., 10., 0., 22.), "hidden syntax: no width");
    }

    use crate::{Editor, PAD};
    use gpui_kit::{
        point, px, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
        WindowHandle,
    };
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
        let l = e.view.layout.as_ref().expect("painted");
        let pl = l.lines.iter().find(|pl| pl.line == line).expect("line");
        let x = col.map_or(px(0.), |c| pl.cells[c].row_x(0));
        let g = &l.geometry;
        point(
            l.text_left + x + px(dx),
            l.bounds.top() + px(PAD + g.y_of(line) + g.height(line) / 2.) - l.scroll_y,
        )
    }

    #[gpui_kit::test]
    fn the_image_under_a_line_is_not_its_text(cx: &mut TestAppContext) {
        use crate::LINE_H;
        use gpui_kit::EntityInputHandler as _;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("tall.png"),
            crate::images::tests_png(300, 600),
        )
        .unwrap();
        let path = dir.path().join("doc.md");
        std::fs::write(&path, "![tall](tall.png)\n\nend\n").unwrap();
        let w = cx.add_window(move |_, cx| Editor::open(Some(path), cx.focus_handle()));
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        // Paint, size the image in the background, paint again.
        for _ in 0..4 {
            w.update(&mut vcx, |_, _, cx| cx.notify()).unwrap();
            vcx.run_until_parked();
        }
        w.update(&mut vcx, |e, window, cx| {
            let g = e.geometry_rc();
            assert!(g.height(0) > 4.0 * LINE_H, "a tall line");
            // The caret's row, which scrolling keeps in view, is the text's.
            assert_eq!(g.row_h(0), LINE_H);
            assert_eq!(g.row_h(2), g.height(2));
            let l = e.view.layout.as_ref().unwrap();
            let (bounds, scroll_y, left) = (l.bounds, l.scroll_y, l.text_left);
            let at = |y: f32| point(left + px(4.0), bounds.top() + px(PAD + y) - scroll_y);
            // A click on the text row hits it; on the image, no text.
            let line = |e: &mut Editor, y| e.painted_line_at(at(y)).map(|(pl, _)| pl.line);
            assert_eq!(line(e, LINE_H / 2.0), Some(0));
            assert_eq!(line(e, LINE_H + 40.0), None);
            assert_eq!(e.char_at_point(at(LINE_H + 40.0)), None);
            // The IME candidate window goes by the text row.
            let r = e.bounds_for_range(0..1, bounds, window, cx).unwrap();
            assert_eq!(r.size.height, px(LINE_H));
        })
        .unwrap();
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
            assert_eq!(hit(2, Some(0), 6.0), pos("aa") + 1);
            assert_eq!(hit(2, Some(1), 6.0), pos("bb") + 1);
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
            e.view.follow_caret = false;
            // The delimiter row (line 3) is the first line on screen.
            e.view.scroll_y = px(PAD + 3. * crate::LINE_H + 0.5);
            e
        });
        let vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
        w.update(cx, |e, _, _| {
            let l = e.view.layout.as_ref().unwrap();
            assert_eq!(l.lines.first().map(|pl| pl.line), Some(3));
            let row = l.lines.iter().find(|pl| pl.line == 4).unwrap();
            assert_eq!(row.cells.len(), 2);
            assert!(row.cells.iter().all(|c| c.w > px(0.)));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn paging_to_a_table_row_off_screen_keeps_the_column(cx: &mut TestAppContext) {
        // Greptile: a grid row that was not painted sent the caret to its
        // first cell, whatever column it came from.
        let doc = format!("{DOC}{}", "line\n".repeat(200));
        let (w, mut vcx) = painted(cx, &doc);
        w.update(&mut vcx, |e, window, _| {
            assert!(e
                .view
                .layout
                .as_ref()
                .unwrap()
                .lines
                .iter()
                .all(|pl| pl.line != 4));
            for s in ["1 |", "2 |"] {
                let o = doc.find(s).unwrap();
                let (_, x) = super::cell_point(e, 4, o, window).unwrap();
                assert_eq!(e.offset_in_row(4, 0, x, window), o, "{s:?}");
            }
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
            assert_eq!(e.view.caret, DOC.find("1 |").unwrap() + 1);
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
            let l = e.view.layout.as_ref().unwrap();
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
                .view
                .layout
                .as_ref()
                .unwrap()
                .lines
                .iter()
                .find(|l| l.line == 4);
            let (one, two) = {
                let pl = pl.unwrap();
                (pl.cells[0].row_x(0), pl.cells[1].row_x(0))
            };
            // The caret is in the header's first cell; the body row isn't
            // the caret's row.
            let b = DOC.find("2 |").unwrap();
            assert_eq!(super::cell_point(e, 4, b, window), Some((0, two)));
            let l = e
                .view
                .layout
                .as_ref()
                .unwrap()
                .lines
                .iter()
                .find(|l| l.line == 2);
            let link = l.unwrap().cells[1].row_x(0);
            let at_b = DOC.find("[bb]").unwrap();
            assert_eq!(
                super::cell_point(e, 2, at_b, window),
                Some((0, link)),
                "not the caret's cell"
            );
            assert_eq!(
                super::cell_point(e, 4, DOC.find("1 |").unwrap(), window),
                Some((0, one))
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

    // Lines: 2 header, 3 delimiter, 4-6 body rows 1-3.
    const GRID: &str = "para\n\n| h | i |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n| 5 | 6 |\n\nend\n";

    /// The table's rows, as their cells' text.
    fn rows(text: &str) -> Vec<Vec<String>> {
        let start = text.find('|').unwrap();
        let end = text.rfind('|').unwrap() + 1;
        let t = markaround_table::Table::parse(text.get(start..end).unwrap()).unwrap();
        (0..t.rows())
            .map(|r| (0..t.cols()).map(|c| t.cell(r, c).unwrap()).collect())
            .collect()
    }

    /// Paint again (after an edit made in a test, which drops the layout).
    fn redraw(w: WindowHandle<Editor>, vcx: &mut VisualTestContext) {
        w.update(vcx, |_, _, cx| cx.notify()).unwrap();
        vcx.run_until_parked();
    }

    /// Hover over the table so its chrome shows, and return where `ch` is.
    fn chrome(
        w: WindowHandle<Editor>,
        vcx: &mut VisualTestContext,
        ch: super::Chrome,
    ) -> Point<Pixels> {
        redraw(w, vcx);
        let over = w.update(vcx, |e, _, _| at(e, 4, Some(0), 2.0)).unwrap();
        vcx.simulate_mouse_move(over, None, Modifiers::none());
        vcx.run_until_parked();
        w.update(vcx, |e, _, _| {
            assert_eq!(e.view.table_hover, Some(2), "the pointer is over the table");
            assert!(e.view.layout.as_ref().unwrap().tables[0].shown);
            let l = e.view.layout.as_ref().unwrap();
            let b = l.tables.iter().find(|b| b.lines.start == 2).unwrap();
            b.chrome
                .iter()
                .find(|(c, _)| *c == ch)
                .unwrap_or_else(|| panic!("{ch:?} is shown"))
                .1
                .center()
        })
        .unwrap()
    }

    #[gpui_kit::test]
    fn grips_show_on_hover_and_drag_rows_and_columns(cx: &mut TestAppContext) {
        use super::Chrome;
        let (w, mut vcx) = painted(cx, GRID);
        // Nothing shows until the pointer comes near.
        w.update(&mut vcx, |e, _, _| {
            let b = &e.view.layout.as_ref().unwrap().tables[0];
            assert!(!b.shown);
            // Yet laid out: a click that beats the hover repaint lands.
            assert!(!b.chrome.is_empty());
        })
        .unwrap();
        let grip = chrome(w, &mut vcx, Chrome::RowGrip(1));
        w.update(&mut vcx, |e, _, _| {
            let b = &e.view.layout.as_ref().unwrap().tables[0];
            let kinds: Vec<_> = b.chrome.iter().map(|c| c.0).collect();
            assert_eq!(
                kinds,
                [
                    Chrome::RowGrip(1),
                    Chrome::RowGrip(2),
                    Chrome::RowGrip(3),
                    Chrome::ColGrip(0),
                    Chrome::ColGrip(1),
                    Chrome::AddRow,
                    Chrome::AddCol,
                ]
            );
        })
        .unwrap();
        // A click on a row grip selects the row.
        vcx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            let s = e.view.cell_sel.clone().expect("the row is selected");
            assert_eq!((s.rows(), s.cols()), (1..2, 0..2));
        })
        .unwrap();
        // Dragged to the last row, it moves there: one undo step.
        let to = w
            .update(&mut vcx, |e, _, _| at(e, 6, Some(0), 2.0))
            .unwrap();
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| {
            let text = e.buffer.text();
            assert_eq!(
                rows(&text),
                [["h", "i"], ["3", "4"], ["5", "6"], ["1", "2"]]
            );
            assert!(text.starts_with("para\n\n|") && text.ends_with("|\n\nend\n"));
            let s = e
                .view
                .cell_sel
                .clone()
                .expect("the moved row stays selected");
            assert_eq!(s.rows(), 3..4);
            e.undo();
            assert_eq!(e.buffer.text(), GRID);
        })
        .unwrap();
        // A column grip moves its column, the same way.
        let grip = chrome(w, &mut vcx, Chrome::ColGrip(1));
        vcx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
        let to = w
            .update(&mut vcx, |e, _, _| at(e, 4, Some(0), 0.0))
            .unwrap();
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(
                rows(&e.buffer.text()),
                [["i", "h"], ["2", "1"], ["4", "3"], ["6", "5"]]
            );
            e.undo();
            assert_eq!(e.buffer.text(), GRID);
        })
        .unwrap();
        // A grip released where it started moves nothing.
        let grip = chrome(w, &mut vcx, Chrome::RowGrip(2));
        vcx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(grip, MouseButton::Left, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(e.buffer.text(), GRID);
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn plus_buttons_append_a_row_and_a_column(cx: &mut TestAppContext) {
        use super::Chrome;
        let (w, mut vcx) = painted(cx, GRID);
        let add = chrome(w, &mut vcx, Chrome::AddRow);
        vcx.simulate_click(add, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            let text = e.buffer.text();
            assert_eq!(rows(&text).len(), 5);
            assert_eq!(rows(&text)[4], ["", ""]);
            // One insertion after the last row: no rewrite.
            assert_eq!(text, GRID.replace("| 6 |\n", "| 6 |\n|   |   |\n"));
            assert_eq!(e.cell_cursor().map(|c| (c.row, c.col)), Some((4, 0)));
            e.undo();
            assert_eq!(e.buffer.text(), GRID);
        })
        .unwrap();
        let add = chrome(w, &mut vcx, Chrome::AddCol);
        vcx.simulate_click(add, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(
                rows(&e.buffer.text()),
                [
                    ["h", "i", ""],
                    ["1", "2", ""],
                    ["3", "4", ""],
                    ["5", "6", ""]
                ]
            );
            assert_eq!(e.cell_cursor().map(|c| (c.row, c.col)), Some((0, 2)));
            e.undo();
            assert_eq!(e.buffer.text(), GRID);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn dragging_across_cells_selects_a_block_that_delete_clears(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, GRID);
        let (from, to) = w
            .update(&mut vcx, |e, _, _| {
                (at(e, 4, Some(0), 2.0), at(e, 5, Some(1), 2.0))
            })
            .unwrap();
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| {
            let s = e.view.cell_sel.clone().expect("a block of cells");
            assert_eq!((s.rows(), s.cols()), (1..3, 0..2));
            // Still a grid: no text selection reaches out of a cell.
            assert!(e.sel().is_empty());
            assert!(e.line_view(4).table.is_some());
        })
        .unwrap();
        vcx.simulate_keystrokes("delete");
        w.update(&mut vcx, |e, _, _| {
            let text = e.buffer.text();
            assert_eq!(rows(&text), [["h", "i"], ["", ""], ["", ""], ["5", "6"]]);
            // Cell Edits: only the two rows changed.
            assert_eq!(
                text,
                GRID.replace("| 1 | 2 |", "|   |   |")
                    .replace("| 3 | 4 |", "|   |   |")
            );
            e.undo();
            assert_eq!(e.buffer.text(), GRID, "one undo step");
        })
        .unwrap();
        // Back in the cell it started in, the drag selects text again.
        redraw(w, &mut vcx);
        let back = w
            .update(&mut vcx, |e, _, _| at(e, 4, Some(0), 20.0))
            .unwrap();
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(back, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(back, MouseButton::Left, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            assert!(e.view.cell_sel.is_none());
            assert_eq!(e.selected_text(), "1");
        })
        .unwrap();
        // Neon: text selected in the first cell, then a block, then back:
        // the text selection starts where the press was, and while the
        // block is selected the caret is in its head cell.
        redraw(w, &mut vcx);
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(back, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            let s = e.view.cell_sel.clone().expect("a block of cells");
            assert_eq!((s.anchor, s.head), ((1, 0), (2, 1)));
            assert_eq!(e.cell_cursor().map(|c| (c.row, c.col)), Some((2, 1)));
        })
        .unwrap();
        vcx.simulate_mouse_move(back, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(back, MouseButton::Left, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            assert!(e.view.cell_sel.is_none());
            assert_eq!(e.selected_text(), "1");
        })
        .unwrap();
    }

    /// The window rect of `ch` in the table starting on `line`, laid out
    /// whether shown or not.
    fn chrome_rect(
        w: WindowHandle<Editor>,
        vcx: &mut VisualTestContext,
        line: usize,
        ch: super::Chrome,
    ) -> gpui_kit::Bounds<Pixels> {
        w.update(vcx, |e, _, _| {
            let l = e.view.layout.as_ref().unwrap();
            let b = l.tables.iter().find(|b| b.lines.start == line).unwrap();
            b.chrome.iter().find(|(c, _)| *c == ch).unwrap().1
        })
        .unwrap()
    }

    #[gpui_kit::test]
    fn chrome_does_not_take_clicks_from_the_lines_around_the_table(cx: &mut TestAppContext) {
        use super::Chrome;
        // Lines: 0 heading, 1 header, 2 delimiter, 3 body, 4 a task.
        let doc = "# A heading over the table\n| h | i |\n|---|---|\n| 1 | 2 |\n- [ ] a task whose text runs under the plus button\n\nend\n";
        let (w, mut vcx) = painted(cx, doc);
        w.update(&mut vcx, |e, _, _| {
            assert!(e.line_view(1).table.is_some());
            assert!(e.line_view(4).table.is_none());
            assert_eq!(e.view.layout.as_ref().unwrap().tables[0].lines, 1..4);
        })
        .unwrap();
        // Where the `+` under the table and the first column's grip would
        // be, over the task's text and the heading's: they are left out.
        let (add, grip) = w
            .update(&mut vcx, |e, _, _| {
                let b = &e.view.layout.as_ref().unwrap().tables[0];
                let kinds: Vec<_> = b.chrome.iter().map(|c| c.0).collect();
                assert_eq!(kinds, [Chrome::RowGrip(1), Chrome::AddCol]);
                let (x0, x1) = b.cols[0];
                (
                    point((b.left + b.right) / 2., b.bottom + px(9.)),
                    point((x0 + x1) / 2., b.top - px(5.5)),
                )
            })
            .unwrap();
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(e.painted_line_at(add).map(|(pl, _)| pl.line), Some(4));
            assert!(e.char_at_point(add).is_some());
            assert_eq!(e.chrome_at(add), None);
            assert_eq!(e.painted_line_at(grip).map(|(pl, _)| pl.line), Some(0));
            assert_eq!(e.chrome_at(grip), None);
        })
        .unwrap();
        vcx.simulate_mouse_move(add, None, Modifiers::none());
        vcx.simulate_click(add, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(e.buffer.text(), doc, "no row appended");
            assert_eq!(
                e.buffer.line_of(e.view.caret),
                4,
                "the caret is in the task"
            );
            // Off the task, so its checkbox is drawn.
            e.move_to(e.buffer.len_bytes(), false, false);
        })
        .unwrap();
        // The checkbox, at the height of the `+` button, toggles.
        redraw(w, &mut vcx);
        let check = w
            .update(&mut vcx, |e, _, _| {
                (0..200)
                    .map(|x| point(add.x - px(x as f32), add.y))
                    .find(|&p| e.task_at_point(p).is_some())
                    .expect("the checkbox")
            })
            .unwrap();
        vcx.simulate_mouse_move(check, None, Modifiers::none());
        vcx.simulate_click(check, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(e.buffer.text(), doc.replace("- [ ]", "- [x]"));
            e.undo();
        })
        .unwrap();
        // A click on the heading where the grip would be is the heading's.
        redraw(w, &mut vcx);
        vcx.simulate_mouse_move(grip, None, Modifiers::none());
        vcx.simulate_click(grip, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            assert!(e.view.cell_sel.is_none(), "no column selected");
            assert_eq!(
                e.buffer.line_of(e.view.caret),
                0,
                "the caret is in the heading"
            );
            assert_eq!(e.buffer.text(), doc);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_click_on_the_plus_before_the_hover_repaint_still_lands(cx: &mut TestAppContext) {
        use super::Chrome;
        let (w, mut vcx) = painted(cx, GRID);
        let add = chrome_rect(w, &mut vcx, 2, Chrome::AddRow).center();
        w.update(&mut vcx, |e, _, _| {
            assert!(!e.view.layout.as_ref().unwrap().tables[0].shown);
        })
        .unwrap();
        // Over the blank line after the table: no text there to yield to.
        vcx.simulate_click(add, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(rows(&e.buffer.text()).len(), 5);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_grip_drag_drops_nothing_once_the_caret_leaves_its_table(cx: &mut TestAppContext) {
        use super::Chrome;
        let doc = format!("{GRID}\n| x | y |\n|---|---|\n| 7 | 8 |\n| 9 | 0 |\n| a | b |\n");
        let (w, mut vcx) = painted(cx, &doc);
        let grip = chrome(w, &mut vcx, Chrome::RowGrip(1));
        vcx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
        let to = w
            .update(&mut vcx, |e, _, _| at(e, 6, Some(0), 2.0))
            .unwrap();
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        // Mid-drag, the keyboard moves the caret into the other table.
        w.update(&mut vcx, |e, _, _| {
            let at = doc.find("| 7").unwrap() + 3;
            e.move_to(at, false, false);
            assert_eq!(e.cell_cursor().map(|c| c.lines.start), Some(10));
        })
        .unwrap();
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(e.buffer.text(), doc, "neither table moved a row");
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
    }

    /// Reading Mode: a drag or Shift+arrows across cells select text, not
    /// cells, and Copy copies it; so does Select All. Tables stay grids.
    #[gpui_kit::test]
    fn reading_mode_selects_text_across_cells_to_copy(cx: &mut TestAppContext) {
        cx.update(crate::bind_editor_keys);
        let (w, mut vcx) = painted(cx, GRID);
        w.update(&mut vcx, |e, _, _| e.toggle_reading_mode())
            .unwrap();
        redraw(w, &mut vcx);
        let (from, to) = w
            .update(&mut vcx, |e, _, _| {
                (at(e, 4, Some(0), 0.0), at(e, 5, Some(1), 0.0))
            })
            .unwrap();
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        let selected = w
            .update(&mut vcx, |e, _, _| {
                assert!(e.view.cell_sel.is_none(), "no block of cells");
                assert!(e.line_view(4).table.is_some(), "still a grid");
                e.selected_text()
            })
            .unwrap();
        assert_eq!(selected, "1 | 2 |\n| 3 | ");
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        let copied = vcx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(copied.as_deref(), Some(selected.as_str()));
        // Shift+arrows from a cell extend the text selection too.
        w.update(&mut vcx, |e, _, _| {
            let p = GRID.find('1').unwrap();
            e.move_to(p, false, false);
        })
        .unwrap();
        vcx.simulate_keystrokes("shift-down shift-right");
        w.update(&mut vcx, |e, _, _| {
            assert!(e.view.cell_sel.is_none());
            assert_eq!(e.selected_text(), "1 | 2 |\n| 3");
        })
        .unwrap();
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-a cmd-c"
        } else {
            "ctrl-a ctrl-c"
        });
        let copied = vcx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(copied.as_deref(), Some(GRID));
        w.update(&mut vcx, |e, _, _| assert_eq!(e.buffer.text(), GRID))
            .unwrap();
    }

    /// A read-only Document's tables show no grips or `+` buttons.
    #[gpui_kit::test]
    fn a_read_only_table_has_no_chrome(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, GRID);
        w.update(&mut vcx, |e, _, _| {
            e.read_only = Some("read-only".into());
            let p = GRID.find('1').unwrap();
            e.move_to(p, false, false);
        })
        .unwrap();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, _| {
            let t = &e.view.layout.as_ref().unwrap().tables[0];
            assert!(t.chrome.is_empty());
        })
        .unwrap();
    }

    // Lines: 2 header, 3 delimiter, 4-5 body.
    const WRAPS: &str = "para\n\n| a | text | r |\n|---|:-:|---:|\n\
        | 1 | one two three four five six seven eight nine ten eleven twelve thirteen \
        fourteen fifteen sixteen seventeen eighteen nineteen twenty | end |\n\
        | x | up<br>mid<BR/>**low** | z |\n\nend\n";

    /// A table too wide for the text column however it is wrapped.
    fn wide_doc() -> String {
        let row = |s: &str| format!("|{}\n", format!(" {s} |").repeat(12));
        format!(
            "para\n\n{}{}{}\nend\n",
            row("heading"),
            row("---"),
            row("unbreakables")
        )
    }

    fn line_of(e: &Editor, line: usize) -> &super::PaintedLine {
        let l = e.view.layout.as_ref().expect("painted");
        l.lines.iter().find(|pl| pl.line == line).expect("line")
    }

    /// The window point just right of x `x` on row `row` of `line`.
    fn on_row(e: &Editor, line: usize, row: usize, x: Pixels) -> Point<Pixels> {
        let l = e.view.layout.as_ref().expect("painted");
        let y = l.geometry.y_of(line) + crate::LINE_H * (row as f32 + 0.5);
        point(
            l.text_left + x + px(1.),
            l.bounds.top() + px(PAD + y) - l.scroll_y,
        )
    }

    #[gpui_kit::test]
    fn a_long_cell_wraps_and_its_row_grows(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, WRAPS);
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, window, _| {
            let width = e.view.column.width;
            let t = &e.view.layout.as_ref().unwrap().tables[0];
            assert!(f32::from(t.right - t.left) <= width + 0.5);
            assert!(t.bar.is_none(), "it fits");
            let pl = line_of(e, 4);
            let n = pl.cells[1].rows.count();
            assert!(n > 1, "the long cell wraps");
            assert_eq!(pl.row_count(), n);
            let g = &e.view.layout.as_ref().unwrap().geometry;
            assert_eq!(g.height(4), crate::LINE_H * n as f32);
            assert_eq!(g.height(2), crate::LINE_H);
            // Each row of the middle column is centred by itself.
            for (i, _, r) in pl.cells[1].rows.iter() {
                let text = r.x_for_index(r.text.trim_end().len());
                let left = pl.cells[1].row_x(i) - pl.cells[1].x;
                let right = pl.cells[1].w - left - text;
                assert!((left - right).abs() < px(1.), "row {i}: {left} {right}");
            }
            // Every character of it: where it is drawn is where a click
            // finds it, and where the IME is told it is.
            let from = WRAPS.find("one two").unwrap();
            // (GPUI takes a click anywhere on a line's last character for
            // its end.)
            let to = WRAPS.find("y | end").unwrap();
            for o in from..to {
                let (row, x) = super::cell_point(e, 4, o, window).unwrap();
                let p = on_row(e, 4, row, x);
                assert_eq!(e.offset_at_point(p), Some(o), "at {o}");
                assert_eq!(e.char_at_point(p), Some(o), "at {o}");
            }
            // Below the shorter cells' text is no character; a click there
            // is still in the cell.
            let x = line_of(e, 4).cells[0].row_x(0);
            let p = on_row(e, 4, 1, x);
            assert_eq!(e.char_at_point(p), None);
            assert_eq!(e.offset_at_point(p), WRAPS.find("1 |"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn up_and_down_go_by_row_inside_a_cell(cx: &mut TestAppContext) {
        cx.update(crate::bind_editor_keys);
        let (w, mut vcx) = painted(cx, WRAPS);
        let place = |e: &mut Editor, window: &gpui_kit::Window| {
            let line = e.buffer.line_of(e.view.caret);
            let col = e.cell_cursor().map(|c| c.col);
            (line, e.point_at(line, e.view.caret, window).0, col)
        };
        let n = w
            .update(&mut vcx, |e, window, cx| {
                window.focus(&e.view.focus, cx);
                let header = WRAPS.find("text").unwrap();
                e.move_to(header, false, false);
                e.cell_rows(4, 1, window)
            })
            .unwrap();
        redraw(w, &mut vcx);
        for row in 0..n {
            vcx.simulate_keystrokes("down");
            let at = w.update(&mut vcx, |e, window, _| place(e, window)).unwrap();
            assert_eq!(at, (4, row, Some(1)));
        }
        vcx.simulate_keystrokes("down");
        let at = w.update(&mut vcx, |e, window, _| place(e, window)).unwrap();
        assert_eq!((at.0, at.2), (5, Some(1)));
        for row in (0..n).rev() {
            vcx.simulate_keystrokes("up");
            let at = w.update(&mut vcx, |e, window, _| place(e, window)).unwrap();
            assert_eq!(at, (4, row, Some(1)));
        }
        vcx.simulate_keystrokes("up");
        w.update(&mut vcx, |e, window, _| {
            assert_eq!(place(e, window), (2, 0, Some(1)));
            assert_eq!(e.buffer.text(), WRAPS);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn br_breaks_a_cells_line_except_where_the_caret_is(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, WRAPS);
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, window, _| {
            let pl = line_of(e, 5);
            let c = &pl.cells[1];
            let rows: Vec<&str> = c.rows.iter().map(|(_, _, r)| r.text.as_ref()).collect();
            assert_eq!(rows, ["up", "mid", "low"]);
            assert_eq!(e.geometry_rc().height(5), 3. * crate::LINE_H);
            for (row, s) in ["up", "mid", "low"].into_iter().enumerate() {
                let o = WRAPS.find(s).unwrap();
                let (r, x) = super::cell_point(e, 5, o, window).unwrap();
                assert_eq!(r, row, "{s}");
                assert_eq!(e.char_at_point(on_row(e, 5, r, x)), Some(o), "{s}");
            }
            // In the cell beside it, it still breaks.
            e.move_to(WRAPS.find("x | up").unwrap(), false, false);
        })
        .unwrap();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(line_of(e, 5).cells[1].rows.count(), 3);
            e.move_to(WRAPS.find("mid").unwrap(), false, false);
        })
        .unwrap();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, _| {
            let pl = line_of(e, 5);
            let shown = pl.view.display.get(pl.cells[1].disp.clone()).unwrap();
            assert!(shown.starts_with("up<br>mid<BR/>"), "{shown:?}");
            assert_eq!(pl.cells[1].rows.count(), 1);
            assert_eq!(e.buffer.text(), WRAPS);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_wide_table_scrolls_sideways_to_the_caret(cx: &mut TestAppContext) {
        let doc = wide_doc();
        let (w, mut vcx) = painted(cx, &doc);
        redraw(w, &mut vcx);
        let table = |e: &Editor| {
            let t = &e.view.layout.as_ref().unwrap().tables[0];
            (t.scroll_x, t.max_x, t.bar.is_some())
        };
        w.update(&mut vcx, |e, _, cx| {
            let (x, max, bar) = table(e);
            assert_eq!(x, px(0.));
            assert!(max > px(100.) && bar);
            // To the end of the last cell.
            let o = doc.rfind("unbreakables").unwrap() + "unbreakables".len();
            e.move_to(o, false, false);
            cx.notify();
        })
        .unwrap();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, window, cx| {
            let (x, max, _) = table(e);
            assert!(x > max - px(60.) && x <= max, "{x} of {max}");
            let (_, at) = super::cell_point(e, 4, e.view.caret, window).unwrap();
            assert!(at > px(0.) && at < px(e.view.column.width), "{at}");
            // A click goes by what shows.
            let p = on_row(e, 4, 0, at - px(3.));
            assert!(e.offset_at_point(p).unwrap() > doc.rfind("unbreak").unwrap());
            // Typing above the table keeps it where it is.
            e.replace_raw(0..0, "new\n\n", true);
            cx.notify();
        })
        .unwrap();
        let was = w.update(&mut vcx, |e, _, _| table(e).0).unwrap();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, cx| {
            assert_eq!(table(e).0, was, "held across the edit");
            let o = e.buffer.text().find("heading").unwrap();
            e.move_to(o, false, false);
            cx.notify();
        })
        .unwrap();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, _| assert_eq!(table(e).0, px(0.)))
            .unwrap();
    }

    #[gpui_kit::test]
    fn the_wheel_and_the_bar_scroll_a_wide_table(cx: &mut TestAppContext) {
        use gpui_kit::{ScrollDelta, ScrollEvent};
        let doc = wide_doc();
        let (w, mut vcx) = painted(cx, &doc);
        redraw(w, &mut vcx);
        let state = |e: &Editor| {
            let l = e.view.layout.as_ref().unwrap();
            (l.tables[0].scroll_x, l.scroll_y)
        };
        let over = w
            .update(&mut vcx, |e, _, _| on_row(e, 4, 0, px(60.)))
            .unwrap();
        let wheel = |vcx: &mut VisualTestContext, x: f32, y: f32, shift: bool| {
            vcx.simulate_event(ScrollEvent {
                position: over,
                delta: ScrollDelta::Pixels(point(px(x), px(y))),
                modifiers: if shift {
                    Modifiers::shift()
                } else {
                    Modifiers::none()
                },
                ..Default::default()
            });
            redraw(w, vcx);
            w.update(vcx, |e, _, _| state(e)).unwrap()
        };
        assert_eq!(wheel(&mut vcx, -30., -2., false), (px(30.), px(0.)));
        assert_eq!(wheel(&mut vcx, 0., -20., true), (px(50.), px(0.)));
        assert_eq!(wheel(&mut vcx, 500., 0., false), (px(0.), px(0.)));
        // Drag the thumb to the end, the pointer leaving the bar.
        let (thumb, room, max) = w
            .update(&mut vcx, |e, _, _| {
                let t = &e.view.layout.as_ref().unwrap().tables[0];
                let bar = t.bar.unwrap();
                let room = t.right - t.left - bar.thumb.size.width;
                (bar.thumb.center(), room, t.max_x)
            })
            .unwrap();
        vcx.simulate_mouse_down(thumb, MouseButton::Left, Modifiers::none());
        let half = point(thumb.x + room / 2., thumb.y + px(40.));
        vcx.simulate_mouse_move(half, MouseButton::Left, Modifiers::none());
        redraw(w, &mut vcx);
        let x = w.update(&mut vcx, |e, _, _| state(e).0).unwrap();
        assert!((x - max / 2.).abs() < px(1.), "{x} of {max}");
        let end = point(thumb.x + room * 2., thumb.y);
        vcx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(state(e).0, max);
            assert!(e.table_bar_drag.is_none());
            assert_eq!(e.view.caret, doc.len(), "the press was the bar's");
            assert!(e.sel().is_empty());
        })
        .unwrap();
        // A press left of the thumb goes back a page.
        let track = w
            .update(&mut vcx, |e, _, _| {
                let t = &e.view.layout.as_ref().unwrap().tables[0];
                point(t.left + px(3.), t.bar.unwrap().thumb.center().y)
            })
            .unwrap();
        vcx.simulate_click(track, Modifiers::none());
        redraw(w, &mut vcx);
        let x = w.update(&mut vcx, |e, _, _| state(e).0).unwrap();
        assert!(x < max);
    }

    #[gpui_kit::test]
    fn what_is_scrolled_out_of_a_wide_table_is_not_hit(cx: &mut TestAppContext) {
        use super::Chrome;
        let doc = wide_doc();
        let (w, mut vcx) = painted(cx, &doc);
        redraw(w, &mut vcx);
        let start = doc.find('|').unwrap();
        w.update(&mut vcx, |e, _, _| {
            // Two turns of the wheel before a paint add up.
            let p = on_row(e, 4, 0, px(60.));
            assert!(e.wheel_table(p, px(-300.)));
            assert!(e.wheel_table(p, px(-2.)));
            assert_eq!(e.scrolled_to(start), px(302.));
        })
        .unwrap();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, _| {
            let width = px(e.view.column.width);
            let shown: Vec<usize> = {
                let cells = &line_of(e, 4).cells;
                let shows = |c: &super::PaintedCell| c.x + c.w > px(0.) && c.x < width;
                (0..cells.len()).filter(|&i| shows(&cells[i])).collect()
            };
            let (first, last) = (shown[0], shown[shown.len() - 1]);
            assert!(first > 0 && last < 11, "{shown:?}");
            // Beside the table: no character, and the caret goes to the
            // nearest column that shows.
            for (x, col) in [(width + px(30.), last), (px(-30.), first)] {
                let p = on_row(e, 4, 0, x);
                assert_eq!(e.char_at_point(p), None);
                assert_eq!(e.table_col_at_point(p), Some(col));
                let o = e.offset_at_point(p).unwrap();
                e.move_to(o, false, false);
                assert_eq!(e.cell_cursor().unwrap().col, col);
                // A dragged column drops there too.
                let t = &e.view.layout.as_ref().unwrap().tables[0];
                assert_eq!(t.drop_at(crate::structure::Axis::Col, p), Some(col));
            }
            let t = &e.view.layout.as_ref().unwrap().tables[0];
            let grips = t
                .chrome
                .iter()
                .filter(|c| matches!(c.0, Chrome::ColGrip(_)));
            assert!(grips.count() <= shown.len());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_deleted_tables_sideways_scroll_goes_with_it(cx: &mut TestAppContext) {
        let one = wide_doc();
        let (w, mut vcx) = painted(cx, &format!("{one}\n{one}"));
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, _| {
            let a = one.find('|').unwrap();
            let b = one.len() + 1 + a;
            // The later table first: the order they were scrolled in is not
            // the order they are in.
            e.scroll_table_to(b, px(20.));
            e.scroll_table_to(a, px(50.));
            e.replace_raw(a..b, "", true);
            assert_eq!(e.scrolled_to(a), px(20.));
            assert_eq!(e.view.table_scrolls.at.len(), 1);
            // Nor does it pass to a table that was not scrolled.
            e.undo();
            e.scroll_table_to(b, px(0.));
            e.scroll_table_to(a, px(50.));
            for over in ["", "x"] {
                e.replace_raw(a..b, over, true);
                assert!(
                    e.scrolled_to(a) == px(0.) && e.view.table_scrolls.at.is_empty(),
                    "{over:?}"
                );
                e.undo();
                e.scroll_table_to(a, px(50.));
            }
            // Its header edited, or the table written anew, it keeps it.
            let header = e.buffer.slice(a..a + 9).unwrap();
            e.replace_raw(a..a + 9, &format!("{header}s"), true);
            assert_eq!(e.scrolled_to(a), px(50.));
            e.replace_raw(0..0, "above\n\n", true);
            assert_eq!(e.scrolled_to(a + 7), px(50.));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn moving_into_a_table_last_painted_as_text_keeps_the_column(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, DOC);
        let pos = |s: &str| DOC.find(s).unwrap();
        w.update(&mut vcx, |e, _, cx| {
            e.move_to(pos("1 |"), false, false);
            e.move_to(pos("2 |"), true, false);
            cx.notify();
        })
        .unwrap();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, window, _| {
            assert!(line_of(e, 4).cells.is_empty(), "painted as text");
            e.move_to(DOC.len(), false, false);
            let (_, x) = super::cell_point(e, 4, pos("2 |"), window).unwrap();
            assert_eq!(e.offset_in_row(4, 0, x, window), pos("2 |"));
        })
        .unwrap();
    }

    /// Reading Mode: a plain click follows a link (with the opener the
    /// test platform's stub), a checkbox click changes nothing, and
    /// tables show no grips or `+` buttons.
    const CODE: &str = "intro\n\n```rust\r\nfn a() {}\r\n```\r\n\nend\n";

    /// Hover over the fenced block in CODE and return its copy button.
    fn copy_button(w: WindowHandle<Editor>, vcx: &mut VisualTestContext) -> Point<Pixels> {
        redraw(w, vcx);
        let over = w.update(vcx, |e, _, _| at(e, 3, None, 4.0)).unwrap();
        vcx.simulate_mouse_move(over, None, Modifiers::none());
        vcx.run_until_parked();
        w.update(vcx, |e, _, _| {
            assert_eq!(
                e.view.code_hover,
                Some((CODE.find("```").unwrap(), super::CodeHit::Block))
            );
            let l = e.view.layout.as_ref().unwrap();
            assert_eq!(l.code_boxes.len(), 1);
            l.code_boxes[0]
                .button
                .expect("the header row is painted")
                .center()
        })
        .unwrap()
    }

    #[gpui_kit::test]
    fn the_copy_button_copies_the_code_and_leaves_the_document(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, CODE);
        let (rev, caret) = w
            .update(&mut vcx, |e, _, _| {
                // Away from the caret the header row hides its fence and
                // shows the badge; the closing fence's row is padding.
                let head = e.line_view(2);
                assert_eq!(head.display, "");
                assert_eq!(head.fence.unwrap().badge.as_deref(), Some("rust"));
                assert_eq!(e.line_view(4).display, "");
                (e.buffer.revision(), e.view.caret)
            })
            .unwrap();
        let button = copy_button(w, &mut vcx);
        vcx.simulate_click(button, Modifiers::none());
        assert_eq!(
            vcx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("fn a() {}\r\n"),
            "the code between the fences, line endings as in the file"
        );
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(e.view.caret, caret, "the caret stays");
            assert_eq!(e.buffer.revision(), rev);
            assert_eq!(e.buffer.text(), CODE);
            assert!(!e.buffer.is_dirty());
            assert!(e.code_copied.is_some(), "the button says Copied");
            // Assistive technology reads the Document's own text.
            let text: String = e
                .a11y_tree()
                .runs
                .runs
                .iter()
                .map(|r| r.text.as_str())
                .collect();
            assert!(text.contains("```rust"), "{text:?}");
        })
        .unwrap();
        // "Copied" goes after a moment.
        vcx.executor()
            .advance_clock(super::super::edit::COPIED_FOR * 2);
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| assert!(e.code_copied.is_none()))
            .unwrap();
    }

    #[gpui_kit::test]
    fn code_hover_and_copied_go_on_edit_and_scroll(cx: &mut TestAppContext) {
        // Neon: they name offsets and painted positions, which an edit or
        // a scroll the mouse did not make leaves stale.
        let doc = format!("{CODE}{}", "line\n".repeat(200));
        let (w, mut vcx) = painted(cx, &doc);
        w.update(&mut vcx, |e, _, _| e.move_to(0, false, false))
            .unwrap();
        copy_button(w, &mut vcx);
        // Scrolled as the keyboard or scrollbar scrolls: no hover.
        w.update(&mut vcx, |e, _, _| e.view.scroll_y = px(30.))
            .unwrap();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, _| assert_eq!(e.view.code_hover, None))
            .unwrap();
        w.update(&mut vcx, |e, _, _| e.view.scroll_y = px(0.))
            .unwrap();
        let button = copy_button(w, &mut vcx);
        vcx.simulate_click(button, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            assert!(e.view.code_hover.is_some() && e.code_copied.is_some());
            e.insert("x", true);
            assert!(e.view.code_hover.is_none(), "an edit drops the hover");
            assert!(e.code_copied.is_none(), "and the Copied label");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn an_earlier_copy_s_timer_leaves_a_later_label(cx: &mut TestAppContext) {
        // Neon: a copy whose label an edit dropped must not clear the
        // label of the next copy when its own time is up.
        let (w, mut vcx) = painted(cx, CODE);
        let code = CODE.find("fn a").unwrap();
        let half = super::super::edit::COPIED_FOR * 2 / 3;
        w.update(&mut vcx, |e, _, cx| {
            assert!(e.copy_code_block(code, cx));
            e.insert("x", true);
        })
        .unwrap();
        vcx.executor().advance_clock(half);
        w.update(&mut vcx, |e, _, cx| assert!(e.copy_code_block(code, cx)))
            .unwrap();
        // The first copy's time is up; the second's is not.
        vcx.executor().advance_clock(half);
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| assert!(e.code_copied.is_some()))
            .unwrap();
        vcx.executor().advance_clock(half);
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| assert!(e.code_copied.is_none()))
            .unwrap();
    }

    #[gpui_kit::test]
    fn front_matter_draws_as_code_with_a_badge(cx: &mut TestAppContext) {
        // As SKILL.md files start: once a rule and a setext heading.
        let doc = "\u{FEFF}---\r\nname: x\r\n---\r\n\r\nbody\r\n";
        let (w, mut vcx) = painted(cx, doc);
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, _| {
            assert!(matches!(
                e.live.blocks().blocks()[0].kind,
                markaround_syntax::BlockKind::FrontMatter(markaround_syntax::FrontMatterKind::Yaml)
            ));
            for caret in [e.buffer.len_bytes(), 0, 6] {
                e.move_to(caret, false, false);
                let head = e.line_view(0);
                assert_eq!(head.display, "---", "{caret}");
                assert_eq!(head.fence.unwrap().badge.as_deref(), Some("YAML"));
                let inside = e.line_view(1);
                assert_eq!(inside.display, "name: x");
                assert!(inside.code_block && inside.heading.is_none());
                assert_eq!(e.line_view(2).display, "---");
                assert!(!e.line_view(2).rule);
            }
            // Line heights never change: no line is a heading.
            let g = &e.view.layout.as_ref().unwrap().geometry;
            assert!((0..3).all(|l| g.height(l) == g.height(4)));
            // Formatting treats it as code, and nothing changed a byte.
            assert_eq!(
                e.format_flags_at(6..6),
                markaround_syntax::format::ActiveFormatFlags::CODE_BLOCK
            );
            assert_eq!(e.buffer.save_bytes(), doc.as_bytes());
        })
        .unwrap();
        // In Reading Mode too.
        w.update(&mut vcx, |e, _, _| {
            e.view.mode = crate::live::ViewMode::Reading;
            assert_eq!(e.line_view(0).fence.unwrap().badge.as_deref(), Some("YAML"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_tab_indented_list_item_block_copies_from_its_first_column(cx: &mut TestAppContext) {
        // Neon: the caret before the backticks is in the block, and the
        // code keeps the columns of a tab past the item's indent.
        let doc = "- ```c\n\tx;\n  ```\n\nend\n";
        let (w, mut vcx) = painted(cx, doc);
        let copied = |w: WindowHandle<Editor>, vcx: &mut VisualTestContext| {
            w.update(vcx, |e, _, cx| assert!(e.copy_code_block(e.view.caret, cx)))
                .unwrap();
            vcx.read_from_clipboard().and_then(|c| c.text())
        };
        w.update(&mut vcx, |e, _, _| {
            assert!(!e.line_view(0).display.contains("```"), "hidden away");
            e.move_to(0, false, false);
            assert!(e.caret_in_fenced_code());
            let head = e.line_view(0);
            assert!(head.display.ends_with("```c"), "{:?}", head.display);
            assert!(head.fence.unwrap().badge.is_none());
        })
        .unwrap();
        assert_eq!(copied(w, &mut vcx).as_deref(), Some("  x;\n"));
        // In Source Mode, without assistive technology, then with it.
        w.update(&mut vcx, |e, _, _| {
            e.toggle_view_mode();
            assert!(e.caret_in_fenced_code());
        })
        .unwrap();
        assert_eq!(copied(w, &mut vcx).as_deref(), Some("  x;\n"));
        w.update(&mut vcx, |e, _, _| {
            e.a11y_tree();
            e.insert("", true);
            assert!(e.caret_in_fenced_code());
            assert!(!e.live.blocks().blocks().is_empty());
        })
        .unwrap();
        assert_eq!(copied(w, &mut vcx).as_deref(), Some("  x;\n"));
    }

    #[gpui_kit::test]
    fn a_pane_too_narrow_for_the_copy_button_has_none(cx: &mut TestAppContext) {
        // Neon: a button sticking out left of the block was cut off.
        let (w, mut vcx) = painted(cx, CODE);
        for (width, fits) in [(800., true), (70., false)] {
            vcx.simulate_resize(gpui_kit::size(px(width), px(600.)));
            vcx.run_until_parked();
            w.update(&mut vcx, |e, _, _| {
                let l = e.view.layout.as_ref().unwrap();
                let b = &l.code_boxes[0];
                assert_eq!(b.button.is_some(), fits, "at {width}");
                assert!(b.button.is_none_or(|r| r.left() >= b.left));
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn reading_mode_draws_the_header_and_copies_too(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, CODE);
        w.update(&mut vcx, |e, _, _| {
            e.toggle_reading_mode();
            // Even with the caret in the block, nothing is revealed.
            e.move_to(CODE.find("fn a").unwrap(), false, false);
            assert_eq!(e.line_view(2).display, "");
        })
        .unwrap();
        let button = copy_button(w, &mut vcx);
        vcx.simulate_click(button, Modifiers::none());
        assert_eq!(
            vcx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("fn a() {}\r\n")
        );
    }

    /// A fenced block in a known language is painted in its syntax
    /// colours, in every View Mode, inside a quote too;
    /// the colours are the drawn Appearance's.
    #[gpui_kit::test]
    fn fenced_code_is_painted_in_syntax_colours(cx: &mut TestAppContext) {
        use super::{run_color, RunStyle};
        use crate::appearance::{Appearance, DARK, LIGHT};
        use crate::live::ViewMode;
        use markaround_highlight::Role;
        let doc = "# T\n\n> ```python\n> def f():\n>     return 'a'\n> ```\n\nend\n";
        let (w, mut vcx) = painted(cx, doc);
        for mode in [ViewMode::Live, ViewMode::Source, ViewMode::Reading] {
            w.update(&mut vcx, |e, _, cx| {
                e.set_view_mode(mode);
                cx.notify();
            })
            .unwrap();
            // The grammar may load in the background first.
            vcx.run_until_parked();
            w.update(&mut vcx, |e, _, _| {
                let l = e.view.layout.as_ref().expect("painted");
                let roles = |line: usize| -> Vec<(String, Role)> {
                    let pl = l.lines.iter().find(|pl| pl.line == line).expect("line");
                    let mut at = 0;
                    let mut out = vec![];
                    for (len, st) in &pl.view.runs {
                        if let Some(r) = st.syntax {
                            out.push((
                                pl.view.display.get(at..at + len).unwrap_or("").to_string(),
                                r,
                            ));
                        }
                        at += len;
                    }
                    out
                };
                let def = roles(3);
                assert!(
                    def.contains(&("def".into(), Role::Keyword)),
                    "{mode:?}: {def:?}"
                );
                assert!(
                    def.contains(&("f".into(), Role::Function)),
                    "{mode:?}: {def:?}"
                );
                let ret = roles(4);
                assert!(
                    ret.contains(&("'a'".into(), Role::String)),
                    "{mode:?}: {ret:?}"
                );
                // No colour on the quote markers or the fences.
                assert!(
                    def.iter().all(|(t, _)| !t.contains('>')),
                    "{mode:?}: {def:?}"
                );
                assert!(roles(2).is_empty() && roles(5).is_empty(), "{mode:?}");
            })
            .unwrap();
        }
        let st = RunStyle {
            syntax: Some(Role::Keyword),
            ..RunStyle::default()
        };
        crate::appearance::set_for_tests(Appearance::Dark);
        assert_eq!(run_color(st), DARK.syntax.keyword);
        crate::appearance::set_for_tests(Appearance::Light);
        assert_eq!(run_color(st), LIGHT.syntax.keyword);
        // Dimmed syntax stays dim.
        assert_eq!(run_color(RunStyle { dim: true, ..st }), LIGHT.faint);
    }

    #[gpui_kit::test]
    fn copy_code_block_copies_the_block_at_the_caret(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, CODE);
        w.update(&mut vcx, |e, _, cx| {
            // At the end, outside the block: nothing to copy.
            assert!(!e.caret_in_fenced_code());
            assert!(!e.copy_code_block(e.view.caret, cx));
            // On the closing fence, in Live Preview: both fences show.
            e.move_to(CODE.find("```\r\n\n").unwrap() + 3, false, false);
            assert_eq!(e.line_view(2).display, "```rust");
            assert_eq!(e.line_view(4).display, "```");
            assert!(e.caret_in_fenced_code());
            // In Source Mode too.
            e.toggle_view_mode();
            assert!(e.caret_in_fenced_code());
        })
        .unwrap();
        w.update(&mut vcx, |e, _, cx| {
            assert!(e.copy_code_block(e.view.caret, cx))
        })
        .unwrap();
        assert_eq!(
            vcx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("fn a() {}\r\n")
        );
        w.update(&mut vcx, |e, _, _| assert_eq!(e.buffer.text(), CODE))
            .unwrap();
    }

    #[gpui_kit::test]
    fn reading_mode_follows_links_and_locks_checkboxes(cx: &mut TestAppContext) {
        let doc = "[site](https://e.com) text\n\n- [ ] task\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let (w, mut vcx) = painted(cx, doc);
        w.update(&mut vcx, |e, _, _| e.toggle_reading_mode())
            .unwrap();
        redraw(w, &mut vcx);
        let (link, check) = w
            .update(&mut vcx, |e, _, _| {
                assert!(e.view.layout.as_ref().unwrap().tables[0].chrome.is_empty());
                let link = at(e, 0, None, 8.0);
                let o = e.char_at_point(link).expect("the link's text");
                assert_eq!(e.link_at(o).as_deref(), Some("https://e.com"));
                // The caret is on the task's line; nothing is revealed, so
                // its checkbox is drawn.
                e.move_to(doc.find("task").unwrap(), false, false);
                let (x0, y) = (at(e, 2, None, -PAD).x, at(e, 2, None, 0.).y);
                let check = (0..200)
                    .map(|x| point(x0 + px(x as f32), y))
                    .find(|&p| e.task_at_point(p).is_some())
                    .expect("the checkbox");
                (link, check)
            })
            .unwrap();
        vcx.simulate_click(check, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(e.buffer.text(), doc, "the checkbox is locked");
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
        assert_eq!(vcx.opened_url(), None);
        vcx.simulate_click(link, Modifiers::none());
        assert_eq!(vcx.opened_url().as_deref(), Some("https://e.com"));
        // Back in Live Preview, a plain click only places the caret.
        w.update(&mut vcx, |e, _, _| e.toggle_reading_mode())
            .unwrap();
        redraw(w, &mut vcx);
        let link = w.update(&mut vcx, |e, _, _| at(e, 0, None, 8.0)).unwrap();
        vcx.simulate_click(link, Modifiers::none());
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(e.buffer.line_of(e.view.caret), 0)
        })
        .unwrap();
    }

    /// A paragraph of one long line, and what follows it.
    fn long_doc() -> String {
        format!(
            "{}end\n\n```\n{}\n```\n",
            "word ".repeat(80),
            "code ".repeat(80)
        )
    }

    /// The painted rows of `line`: (display range, x of the row's start).
    fn rows_of(e: &Editor, line: usize) -> Vec<std::ops::Range<usize>> {
        let l = e.view.layout.as_ref().expect("painted");
        let pl = l.lines.iter().find(|pl| pl.line == line).expect("line");
        (0..pl.rows.count()).map(|r| pl.rows.range(r)).collect()
    }

    /// The window point `dx` into row `row` of `line`, mid-row.
    fn at_row(e: &Editor, line: usize, row: usize, dx: f32) -> Point<Pixels> {
        let l = e.view.layout.as_ref().expect("painted");
        let g = &l.geometry;
        point(
            l.text_left + px(dx),
            l.bounds.top() + px(PAD + g.y_of(line) + g.row_h(line) * (row as f32 + 0.5))
                - l.scroll_y,
        )
    }

    #[gpui_kit::test]
    fn long_lines_wrap_to_the_column_in_every_view_mode(cx: &mut TestAppContext) {
        use crate::live::ViewMode;
        use crate::LINE_H;
        let doc = long_doc();
        let (w, mut vcx) = painted(cx, &doc);
        w.update(&mut vcx, |e, _, _| e.move_to(0, false, false))
            .unwrap();
        for mode in [ViewMode::Live, ViewMode::Reading, ViewMode::Source] {
            if w.update(&mut vcx, |e, _, _| e.view.mode).unwrap() != mode {
                // Not the resize: switching modes, drawn before timing.
                w.update(&mut vcx, |e, _, _| e.set_view_mode(mode)).unwrap();
                redraw(w, &mut vcx);
            }
            redraw(w, &mut vcx);
            w.update(&mut vcx, |e, _, _| {
                let col = px(e.view.column.width);
                let rows = rows_of(e, 0);
                assert!(rows.len() >= 2, "{mode:?}: {rows:?}");
                // Rows cover the line, in order, each breaking after a space.
                assert_eq!(rows[0].start, 0);
                assert_eq!(rows.last().unwrap().end, "word ".repeat(80).len() + 3);
                for r in rows.windows(2) {
                    assert_eq!(r[0].end, r[1].start);
                    assert_eq!(doc.get(r[0].end - 1..r[0].end), Some(" "), "{mode:?}");
                }
                let l = e.view.layout.as_ref().unwrap();
                let pl = l.lines.iter().find(|pl| pl.line == 0).unwrap();
                for (_, x, row) in pl.rows.iter() {
                    // Only its trailing space may pass the column's edge.
                    let text = row.text.trim_end();
                    assert!(x + row.x_for_index(text.len()) <= col, "{mode:?}");
                }
                // The geometry has the line's rows.
                let g = l.geometry.clone();
                assert_eq!(g.height(0), LINE_H * rows.len() as f32, "{mode:?}");
                // Code keeps its lines whole when rendered; Source Mode
                // wraps everything.
                let code = rows_of(e, 3);
                if mode == ViewMode::Source {
                    assert!(code.len() >= 2);
                } else {
                    assert_eq!(code.len(), 1, "{mode:?}");
                    assert_eq!(g.height(3), LINE_H);
                }
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn rendered_prose_keeps_to_a_readable_measure(cx: &mut TestAppContext) {
        use crate::live::ViewMode;
        let (w, mut vcx) = painted(cx, &long_doc());
        w.update(&mut vcx, |e, _, _| {
            let l = e.view.layout.as_ref().unwrap();
            // A wide window: the measure, centred.
            assert_eq!(e.view.column.width, crate::wrap::MEASURE);
            let left = l.text_left - l.bounds.left();
            let right = l.bounds.right() - (l.text_left + px(e.view.column.width));
            assert!((left - right).abs() < px(1.), "{left:?} {right:?}");
            e.set_view_mode(ViewMode::Source);
        })
        .unwrap();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, _| {
            let l = e.view.layout.as_ref().unwrap();
            assert_eq!(l.text_left - l.bounds.left(), px(PAD));
            assert!(e.view.column.width > crate::wrap::MEASURE);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn clicks_and_arrows_move_by_rows(cx: &mut TestAppContext) {
        let doc = long_doc();
        let (w, mut vcx) = painted(cx, &doc);
        w.update(&mut vcx, |e, _, _| e.move_to(0, false, false))
            .unwrap();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, window, _| {
            let rows = rows_of(e, 0);
            // A click on the second row lands in it.
            let o = e.offset_at_point(at_row(e, 0, 1, 30.0)).unwrap();
            assert!(rows[1].contains(&o), "{o} in {rows:?}");
            // Past a row's end: before the space it broke at, on that row.
            let o = e.offset_at_point(at_row(e, 0, 0, 2000.0)).unwrap();
            assert_eq!(o, rows[0].end - 1);
            // Down and Up keep to the column, by rows.
            e.move_to(2, false, false);
            e.vertical(1, false, window);
            assert_eq!(e.view.caret, rows[1].start + 2);
            e.vertical(1, false, window);
            assert_eq!(e.view.caret, rows[2].start + 2);
            e.vertical(-2, false, window);
            assert_eq!(e.view.caret, 2);
            // Home and End: the row's start and end.
            e.move_to(rows[1].start + 3, false, false);
            let end = e.row_edge(true, window);
            assert_eq!(end, rows[1].end - 1);
            assert_eq!(e.row_edge(false, window), rows[1].start);
            // The last row's end is the line's.
            e.move_to(rows.last().unwrap().start + 1, false, false);
            assert_eq!(e.row_edge(true, window), e.buffer.line_end(0));
            // Down from the last row goes to the next line.
            e.vertical(1, false, window);
            assert_eq!(e.buffer.line_of(e.view.caret), 1);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn ime_bounds_follow_the_caret_row(cx: &mut TestAppContext) {
        use gpui_kit::EntityInputHandler as _;
        let doc = long_doc();
        let (w, mut vcx) = painted(cx, &doc);
        w.update(&mut vcx, |e, _, _| e.move_to(0, false, false))
            .unwrap();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, window, cx| {
            let rows = rows_of(e, 0);
            let bounds = e.view.layout.as_ref().unwrap().bounds;
            let o = rows[1].start + 1;
            let r = e.bounds_for_range(o..o + 1, bounds, window, cx).unwrap();
            let want = at_row(e, 0, 1, 0.);
            assert!(r.top() < want.y && want.y < r.bottom(), "{r:?} {want:?}");
            assert!(r.left() < want.x + px(20.));
            // The point maps back to the offset.
            let back = e
                .character_index_for_point(point(r.left() + px(1.), r.center().y), window, cx)
                .unwrap();
            assert_eq!(back, o);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_resize_rewraps_and_keeps_the_top_line_in_place(cx: &mut TestAppContext) {
        let mut doc = String::new();
        for i in 0..400 {
            doc.push_str(&format!("{i} {}\n\n", "word ".repeat(40)));
        }
        let (w, mut vcx) = painted(cx, &doc);
        w.update(&mut vcx, |e, _, cx| {
            e.set_view_mode(crate::live::ViewMode::Source);
            e.move_to(0, false, false);
            e.view.scroll_y = px(5000.);
            cx.notify();
        })
        .unwrap();
        redraw(w, &mut vcx);
        let top_line = |e: &Editor| {
            let l = e.view.layout.as_ref().unwrap();
            l.geometry
                .line_at(f32::from(l.scroll_y - px(PAD)), e.buffer.len_lines())
        };
        let (line, rows) = w
            .update(&mut vcx, |e, _, _| {
                (top_line(e), rows_of(e, top_line(e)).len())
            })
            .unwrap();
        for width in [700., 400., 1200.] {
            vcx.simulate_resize(gpui_kit::size(px(width), px(800.)));
            vcx.run_until_parked();
            w.update(&mut vcx, |e, _, _| {
                assert_eq!(top_line(e), line, "at {width}");
                let n = rows_of(e, line).len();
                if width < 1000. {
                    assert!(n > rows, "narrower: more rows ({n} vs {rows})");
                }
                // Painted lines are measured; the rest are estimates.
                let l = e.view.layout.as_ref().unwrap();
                for pl in &l.lines {
                    assert_eq!(l.geometry.rows(pl.line), pl.rows.count().max(1));
                }
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn the_scrollbar_drags_and_pages(cx: &mut TestAppContext) {
        let doc = "line\n".repeat(500);
        let (w, mut vcx) = painted(cx, &doc);
        w.update(&mut vcx, |e, _, cx| {
            e.move_to(0, false, false);
            e.view.scroll_y = px(0.);
            cx.notify();
        })
        .unwrap();
        redraw(w, &mut vcx);
        let (thumb, track, view_h) = w
            .update(&mut vcx, |e, _, _| {
                let l = e.view.layout.as_ref().unwrap();
                let sb = l.scrollbar.expect("a long Document has a scrollbar");
                (sb.thumb, sb.track, l.bounds.size.height)
            })
            .unwrap();
        // A click in the track below the thumb: a page down.
        let below = point(thumb.center().x, track.bottom() - px(5.));
        vcx.simulate_click(below, Modifiers::none());
        let scrolled = w.update(&mut vcx, |e, _, _| e.view.scroll_y).unwrap();
        assert_eq!(scrolled, view_h - px(crate::LINE_H));
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(e.view.caret, 0, "the caret stays")
        })
        .unwrap();
        // Dragging the thumb to the bottom scrolls to the end.
        let thumb = w
            .update(&mut vcx, |e, _, _| {
                e.view.layout.as_ref().unwrap().scrollbar.unwrap().thumb
            })
            .unwrap();
        vcx.simulate_mouse_down(thumb.center(), MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(
            point(thumb.center().x, track.bottom() + px(50.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        vcx.simulate_mouse_up(
            point(thumb.center().x, track.bottom() + px(50.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| {
            let l = e.view.layout.as_ref().unwrap();
            assert_eq!(l.scroll_y, l.max_scroll);
            assert!(e.scrollbar_drag.is_none());
            assert_eq!(e.view.caret, 0);
        })
        .unwrap();
        // A short Document has none.
        let (w, _vcx) = painted(cx, "short\n");
        w.update(cx, |e, _, _| {
            assert!(e.view.layout.as_ref().unwrap().scrollbar.is_none())
        })
        .unwrap();
    }

    /// Glyphs after a tab move to the next tab stop; the tab's own glyph
    /// stays where it starts, and every glyph keeps its byte index.
    #[test]
    fn tab_stops_move_the_glyphs_after_each_tab() {
        use gpui_kit::{FontId, GlyphId, LineLayout, ShapedGlyph, ShapedGlyphs, ShapedRun};
        // "ab\tc\td", each glyph 10 wide, the tabs shaped as spaces.
        let glyphs = (0..6)
            .map(|i| ShapedGlyph {
                id: GlyphId(0),
                position: point(px(10. * i as f32), px(0.)),
                index: i,
                is_emoji: false,
            })
            .collect();
        let layout = LineLayout {
            font_size: px(14.),
            width: px(60.),
            ascent: px(10.),
            descent: px(4.),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                glyphs: ShapedGlyphs::from_vec(glyphs),
            }],
            len: 6,
        };
        let out = super::with_tab_stops(&layout, &[2, 4], px(32.));
        let xs: Vec<(usize, f32)> = out.runs[0]
            .glyphs
            .iter()
            .map(|g| (g.index, f32::from(g.position.x)))
            .collect();
        // a, b, the tab at 20; c at the stop 32; the tab at 42; d at 64.
        assert_eq!(
            xs,
            [(0, 0.), (1, 10.), (2, 20.), (3, 32.), (4, 42.), (5, 64.)]
        );
        assert_eq!(out.width, px(74.));
        assert_eq!(out.x_for_index(3), px(32.));
        assert_eq!(out.closest_index_for_x(px(30.)), 3);
        // A tab starting just short of a stop goes on to the next one.
        let near = super::with_tab_stops(&layout, &[2], px(22.));
        assert_eq!(near.x_for_index(3), px(44.));
        // No tabs: unchanged.
        let same = super::with_tab_stops(&layout, &[], px(32.));
        assert_eq!(same.width, layout.width);
    }

    /// A layout of glyphs at (byte index, x), split into runs of `per_run`
    /// glyphs, `width` wide.
    fn glyph_layout(glyphs: &[(usize, f32)], per_run: usize, width: f32) -> gpui_kit::LineLayout {
        use gpui_kit::{FontId, GlyphId, LineLayout, ShapedGlyph, ShapedGlyphs, ShapedRun};
        LineLayout {
            font_size: px(14.),
            width: px(width),
            ascent: px(10.),
            descent: px(4.),
            runs: glyphs
                .chunks(per_run.max(1))
                .map(|c| ShapedRun {
                    font_id: FontId(0),
                    glyphs: ShapedGlyphs::from_vec(
                        c.iter()
                            .map(|&(index, x)| ShapedGlyph {
                                id: GlyphId(0),
                                position: point(px(x), px(0.)),
                                index,
                                is_emoji: false,
                            })
                            .collect(),
                    ),
                })
                .collect(),
            len: glyphs.last().map_or(0, |g| g.0 + 1),
        }
    }

    /// The glyphs' (index, x), run after run.
    fn glyph_xs(l: &gpui_kit::LineLayout) -> Vec<(usize, f32)> {
        l.runs
            .iter()
            .flat_map(|r| r.glyphs.iter())
            .map(|g| (g.index, f32::from(g.position.x)))
            .collect()
    }

    /// `with_tab_stops` by its definition: each tab from `x_for_index`,
    /// rescanned per tab.
    fn tab_stops_by_definition(
        layout: &gpui_kit::LineLayout,
        tabs: &[usize],
        stop: f32,
    ) -> Vec<(usize, f32)> {
        let min = stop / super::TAB_COLUMNS * 0.95;
        let mut shifts = vec![];
        let mut shift = 0f32;
        for &t in tabs {
            let start = f32::from(layout.x_for_index(t)) + shift;
            let end = f32::from(layout.x_for_index(t + 1)) + shift;
            let stops = ((start + min) / stop).floor() + 1.0;
            shift += stop * stops - end;
            shifts.push((t, shift));
        }
        glyph_xs(layout)
            .into_iter()
            .map(|(i, x)| {
                let s = shifts
                    .iter()
                    .rev()
                    .find(|&&(t, _)| t < i)
                    .map_or(0., |s| s.1);
                (i, x + s)
            })
            .collect()
    }

    /// Tab stops are found in one pass over the glyphs, however many tabs
    /// a line holds, and agree with their definition: consecutive tabs, a
    /// tab at the end, runs split anywhere (bug: each tab rescanned the
    /// line, so a line of thousands of tabs took seconds to shape).
    #[test]
    fn tab_stops_take_one_pass_over_a_line_of_many_tabs() {
        // "a\t\tbc\td\t": a 10 wide, the rest 7.
        let glyphs = [
            (0, 0.),
            (1, 10.),
            (2, 17.),
            (3, 24.),
            (4, 31.),
            (5, 38.),
            (6, 45.),
            (7, 52.),
        ];
        for per_run in 1..=8 {
            let l = glyph_layout(&glyphs, per_run, 59.);
            for tabs in [&[1usize, 2, 5, 7][..], &[7], &[1], &[]] {
                let out = super::with_tab_stops(&l, tabs, px(28.));
                assert_eq!(
                    glyph_xs(&out),
                    tab_stops_by_definition(&l, tabs, 28.),
                    "{per_run} {tabs:?}"
                );
            }
        }
        // 40,000 tabs between letters: linear, not quadratic.
        let n = 80_000;
        let glyphs: Vec<(usize, f32)> = (0..n).map(|i| (i, 7. * i as f32)).collect();
        let tabs: Vec<usize> = (1..n).step_by(2).collect();
        let l = glyph_layout(&glyphs, 1000, 7. * n as f32);
        let t = std::time::Instant::now();
        let out = super::with_tab_stops(&l, &tabs, px(28.));
        assert!(
            t.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            t.elapsed()
        );
        // Each letter after a tab starts on a stop.
        let xs = glyph_xs(&out);
        for &(i, x) in xs.iter().skip(2).step_by(2).take(50) {
            assert_eq!(x % 28., 0., "glyph {i} at {x}");
        }
    }

    /// A right-to-left line keeps its tabs as shaped (a space): its glyphs
    /// are not in byte order, so a tab's end can come before its start
    /// (bug: `שלום\tעולם` moved the wrong glyphs over the text before).
    #[test]
    fn a_right_to_left_line_keeps_its_tabs_as_shaped() {
        // "אב\tגד" drawn right to left: 2-byte letters, the tab at 4.
        let glyphs = [(7, 0.), (5, 9.), (4, 18.), (2, 23.), (0, 32.)];
        let l = glyph_layout(&glyphs, 2, 41.);
        let out = super::with_tab_stops(&l, &[4], px(28.));
        assert_eq!(glyph_xs(&out), glyph_xs(&l));
        assert_eq!(out.width, l.width);
        // In byte order, the same tab is widened.
        let ltr = glyph_layout(&[(0, 0.), (2, 9.), (4, 18.), (5, 23.), (7, 32.)], 2, 41.);
        assert_eq!(
            super::with_tab_stops(&ltr, &[4], px(28.)).x_for_index(5),
            px(28.)
        );
    }

    /// A tab in Live Preview prose is drawn as a gap to a tab stop (a
    /// proportional font draws a raw tab with no width), and offsets and
    /// x still map both ways across it (bug: `Col1\tCol2` drew
    /// `Col1Col2`).
    #[gpui_kit::test]
    fn a_tab_in_prose_reaches_a_tab_stop(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, "x\n");
        w.update(&mut vcx, |_, window, _| {
            let text = "Col1\tCol2\tCol3";
            for prose in [true, false] {
                let mut view = crate::preview::LineView::source(text);
                view.prose = prose;
                let shaped = super::shape(&view, window);
                assert_eq!(shaped.text.as_ref(), text, "the text as it is");
                let c = shaped.x_for_index(1) - shaped.x_for_index(0);
                let (tab, col2) = (shaped.x_for_index(4), shaped.x_for_index(5));
                assert!(col2 - tab >= c * 0.9, "prose {prose}: {tab:?} {col2:?}");
                let (tab2, col3) = (shaped.x_for_index(9), shaped.x_for_index(10));
                assert!(col3 > tab2);
                // Col2 and Col3 start on tab stops: a leading tab reaches
                // the first.
                let mut lead = crate::preview::LineView::source("\tx");
                lead.prose = prose;
                let stop = super::shape(&lead, window).x_for_index(1);
                assert!(stop > c, "prose {prose}: {stop:?}");
                for x in [col2, col3] {
                    let n = f32::from(x) / f32::from(stop);
                    assert!(
                        (n - n.round()).abs() < 0.01,
                        "prose {prose}: {x:?} {stop:?}"
                    );
                }
                for d in 0..=text.len() {
                    let x = shaped.x_for_index(d);
                    assert_eq!(shaped.closest_index_for_x(x), d, "prose {prose}: {d}");
                }
            }
        })
        .unwrap();
    }

    /// An image chip is no wider than the column, and a text too long for
    /// it is cut off at its inner edge (bug: a long decode error ran past
    /// the chip's border and off the window).
    #[test]
    fn a_long_chip_text_is_cut_off_inside_the_chip() {
        let at = point(px(100.), px(50.));
        let (b, cut) = super::chip_bounds(at, px(900.), px(400.));
        assert_eq!(b.size.width, px(400.));
        assert_eq!(cut, Some(px(490.)));
        let (b, cut) = super::chip_bounds(at, px(100.), px(400.));
        assert_eq!(b.size.width, px(120.));
        assert_eq!(cut, None, "a text that fits is drawn whole");
    }

    /// In a column narrower than the padding and the fade, a chip's cut
    /// and its fade stay inside its left border (bug: the 28px fade was
    /// drawn left of the chip in a narrow pane).
    #[test]
    fn a_narrow_chip_keeps_its_fade_inside_it() {
        let at = point(px(100.), px(50.));
        for col in [39., 30., 12., 1.] {
            let (b, cut) = super::chip_bounds(at, px(900.), px(col));
            let cut = cut.unwrap();
            assert!(cut > b.left() && cut <= b.right(), "{col}: {cut:?}");
            if let Some(q) = super::chip_fade(b, cut, super::pal().error_chip_bg) {
                assert!(
                    q.bounds.left() >= b.left() + px(1.),
                    "{col}: {:?}",
                    q.bounds
                );
                assert!(q.bounds.right() <= b.right(), "{col}: {:?}", q.bounds);
                assert!(q.bounds.size.width > px(0.), "{col}");
            }
        }
        let (b, cut) = super::chip_bounds(at, px(900.), px(400.));
        let q = super::chip_fade(b, cut.unwrap(), super::pal().error_chip_bg).unwrap();
        assert_eq!(q.bounds.size.width, px(28.), "a wide chip's fade is whole");
    }

    #[gpui_kit::test]
    fn wrapped_rows_map_offsets_and_x_both_ways(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, "x\n");
        w.update(&mut vcx, |_, window, _| {
            let text = "- alpha beta gamma delta epsilon zeta";
            let view = crate::preview::LineView::source(text);
            let shaped = super::shape(&view, window);
            let cw = shaped.x_for_index(1);
            let rows = crate::wrap::Rows::wrap(shaped, cw * 14., crate::wrap::hang_at(text));
            assert!(rows.count() >= 3);
            // Rows after the first hang under the item's text.
            assert_eq!(rows.row_x(1), cw * 2.);
            for d in 0..=text.len() {
                let (r, x) = rows.position(d);
                assert!(rows.range(r).contains(&d) || d == text.len());
                // Back from x: the same offset, except a row's end, which
                // is drawn as the next row's start.
                let back = rows.closest_index(r, x);
                assert_eq!(back, d, "offset {d}");
            }
            // A selection across rows covers each to its end.
            let spans = rows.spans(3, rows.range(2).start + 2);
            assert_eq!(spans.len(), 3);
            assert_eq!(spans[0].0, 0);
            assert!(spans[1].1 == rows.row_x(1));
        })
        .unwrap();
    }

    /// PRD 3: a 5 MB, 50,000-line Document re-wraps on a window resize
    /// within a frame. Only the lines in view are shaped; the rest of the
    /// geometry is estimated from line lengths, in one pass.
    #[gpui_kit::test]
    fn resizing_a_large_document_stays_within_budget(cx: &mut TestAppContext) {
        let mut doc = String::new();
        for i in 0..5_000 {
            doc.push_str(&format!("## Section *{i}*\n\n"));
            for _ in 0..4 {
                doc.push_str(&"word ".repeat(50));
                doc.push_str("\n\n");
            }
        }
        assert!(doc.len() > 5_000_000 && doc.lines().count() >= 50_000);
        let (w, mut vcx) = painted(cx, &doc);
        w.update(&mut vcx, |e, _, cx| {
            e.move_to(doc.len() / 2, false, false);
            cx.notify();
        })
        .unwrap();
        redraw(w, &mut vcx);
        let budget = std::time::Duration::from_millis(if cfg!(debug_assertions) { 50 } else { 8 });
        let mut times = vec![];
        // Source Mode's column is the window's width: every resize re-wraps.
        let modes = [crate::live::ViewMode::Live, crate::live::ViewMode::Source];
        let widths = [900., 700., 1300., 500., 1100., 800.];
        for (i, (mode, width)) in modes
            .into_iter()
            .flat_map(|m| widths.into_iter().map(move |w| (m, w)))
            .enumerate()
        {
            if w.update(&mut vcx, |e, _, _| e.view.mode).unwrap() != mode {
                // Not the resize: switching modes, drawn before timing.
                w.update(&mut vcx, |e, _, _| e.set_view_mode(mode)).unwrap();
                redraw(w, &mut vcx);
            }
            let t = std::time::Instant::now();
            vcx.simulate_resize(gpui_kit::size(px(width), px(900. - 10. * i as f32)));
            vcx.run_until_parked();
            times.push(t.elapsed());
            w.update(&mut vcx, |e, _, _| {
                let l = e.view.layout.as_ref().unwrap();
                // Only what is in view was shaped.
                assert!(l.lines.len() < 100, "{}", l.lines.len());
                assert!(l.scrollbar.is_some());
            })
            .unwrap();
        }
        times.sort();
        let median = times[times.len() / 2];
        eprintln!("resize frames: {times:?}");
        assert!(median < budget, "{median:?} (budget {budget:?})");
    }

    /// Neon: after the caret moves onto a line whose syntax it reveals,
    /// keys and IME queries before the next paint use the revealed view,
    /// not the painted one.
    #[gpui_kit::test]
    fn rows_asked_before_the_next_paint_follow_the_revealed_view(cx: &mut TestAppContext) {
        let doc = format!("{}\n\nend\n", "**bold** ".repeat(70));
        let (w, mut vcx) = painted(cx, &doc);
        w.update(&mut vcx, |e, window, _| {
            let painted = e.view.layout.as_ref().unwrap().lines[0].view.clone();
            e.move_to(0, false, false);
            e.move_to(e.buffer.line_end(0), true, false);
            let now = e.line_view(0);
            assert_ne!(painted, now, "the selection reveals syntax");
            let (view, rows) = e.visual_line(0, window);
            assert_eq!(view, now);
            let fresh = e.rows_for(0, &now, window);
            let ranges =
                |r: &crate::wrap::Rows| (0..r.count()).map(|i| r.range(i)).collect::<Vec<_>>();
            assert_eq!(ranges(&rows), ranges(&fresh));
            assert_eq!(e.row_count(0, px(0.), window), fresh.count());
        })
        .unwrap();
    }

    /// Neon: scrolled to the bottom of lines estimated far taller than
    /// they are drawn (long link targets, hidden), every painted line is
    /// measured and the lines fill the view.
    #[gpui_kit::test]
    fn every_painted_line_is_measured_after_a_jump_to_the_end(cx: &mut TestAppContext) {
        let line = format!("[a](https://e.com/{})", "x".repeat(900));
        let doc = format!("{}end", format!("{line}\n").repeat(300));
        // First painted at the top: nothing near the end is measured.
        let w = cx.add_window(move |_, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(doc.as_bytes()).unwrap();
            e.live.reset();
            e.view.follow_caret = false;
            e
        });
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, cx| {
            assert_eq!(e.view.layout.as_ref().unwrap().lines[0].line, 0);
            e.view.follow_caret = false;
            e.view.scroll_y = px(1e9);
            cx.notify();
        })
        .unwrap();
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| {
            let l = e.view.layout.as_ref().unwrap();
            let n = e.buffer.len_lines();
            assert_eq!(l.scroll_y, l.max_scroll);
            let (first, last) =
                super::painted_range(&l.geometry, l.scroll_y, l.bounds.size.height, n);
            assert_eq!(last, n, "the end is in view");
            for line in first..last {
                let pl = l.lines.iter().find(|pl| pl.line == line).expect("painted");
                assert_eq!(l.geometry.rows(line), pl.rows.count().max(1), "line {line}");
            }
            // Drawn one row each: the view is full of lines, no gaps.
            assert!(last - first > 10, "{first}..{last}");
        })
        .unwrap();
    }

    #[test]
    fn quads_are_cut_off_at_the_edge() {
        use gpui_kit::{fill, rgb, size, Bounds};
        let q = |x: f32, w: f32| {
            fill(
                Bounds::new(point(px(x), px(0.)), size(px(w), px(4.))),
                rgb(0),
            )
        };
        let mut qs = vec![q(0., 50.), q(80., 40.), q(120., 10.), q(10., 20.)];
        super::clip_right(&mut qs, px(100.));
        let rights: Vec<_> = qs.iter().map(|q| q.bounds.right()).collect();
        assert_eq!(rights, [px(50.), px(100.), px(120.), px(30.)]);
        assert_eq!(qs[2].bounds.size.width, px(0.), "wholly past: nothing");
    }

    /// Every edit puts the rows of wrapped lines back to estimates. Typing
    /// must still leave the caret's line where it is on screen, whatever
    /// the estimates of the lines above it are off by.
    #[gpui_kit::test]
    fn typing_holds_the_carets_line_on_screen(cx: &mut TestAppContext) {
        // The caret's line's top, from the top of the view.
        let y = |e: &Editor| {
            let l = e.view.layout.as_ref().unwrap();
            f32::from(px(l.geometry.y_of(e.buffer.line_of(e.view.caret))) - l.scroll_y)
        };
        for para in [
            "illi till fill ".repeat(30),
            "WOMWM MAWMW ".repeat(30),
            "word and more text ".repeat(20),
        ] {
            let (w, mut vcx) = painted(cx, &format!("{para}\n\n").repeat(60));
            for nth in [0, 2, 6, 8] {
                w.update(&mut vcx, |e, _, cx| {
                    e.move_to(0, false, false);
                    e.view.follow_caret = false;
                    e.view.scroll_y = px(1500. + 100. * nth as f32);
                    cx.notify();
                })
                .unwrap();
                redraw(w, &mut vcx);
                // As a click: the caret goes to the end of a line in view.
                w.update(&mut vcx, |e, _, _| {
                    let l = e.view.layout.as_ref().unwrap();
                    // The first is cut off at the top.
                    let line = l.lines[nth + 2].line;
                    let end = e.buffer.line_end(line);
                    e.move_to(end, false, false);
                })
                .unwrap();
                redraw(w, &mut vcx);
                let before = w.update(&mut vcx, |e, _, _| y(e)).unwrap();
                for text in ["a", "b", " "] {
                    w.update(&mut vcx, |e, _, _| e.insert(text, false)).unwrap();
                    redraw(w, &mut vcx);
                    let now = w.update(&mut vcx, |e, _, _| y(e)).unwrap();
                    assert!((now - before).abs() < 0.5, "{before} then {now}");
                }
                // Enter goes down by the line's own height, no more.
                let h = w
                    .update(&mut vcx, |e, _, _| {
                        let line = e.buffer.line_of(e.view.caret);
                        let h = e.view.layout.as_ref().unwrap().geometry.height(line);
                        e.insert("\n", true);
                        h
                    })
                    .unwrap();
                redraw(w, &mut vcx);
                let now = w.update(&mut vcx, |e, _, _| y(e)).unwrap();
                assert!((now - before - h).abs() < 0.5, "{before} + {h}, not {now}");
            }
        }
    }

    /// The same at either end of the Document, where the estimates would
    /// put the scroll offset past the end (found by the Neon review).
    #[gpui_kit::test]
    fn typing_holds_the_view_at_the_documents_ends(cx: &mut TestAppContext) {
        let top = |e: &Editor, line: usize| {
            let l = e.view.layout.as_ref().unwrap();
            f32::from(px(l.geometry.y_of(line)) - l.scroll_y)
        };
        for para in ["WOMWM MAWMW ".repeat(30), "illi till fill ".repeat(30)] {
            let (w, mut vcx) = painted(cx, &format!("{para}\n\n").repeat(60));
            for (scroll, nth) in [(0., 4), (0., 0), (1e6, 1), (1e6, 4)] {
                w.update(&mut vcx, |e, _, cx| {
                    e.move_to(0, false, false);
                    e.view.follow_caret = false;
                    e.view.scroll_y = px(scroll);
                    cx.notify();
                })
                .unwrap();
                redraw(w, &mut vcx);
                let (line, at) = w
                    .update(&mut vcx, |e, _, _| {
                        let l = e.view.layout.as_ref().unwrap();
                        let line = l.lines[nth].line;
                        let start = e.buffer.line_start(line);
                        // In a row that is in view.
                        let end = e.buffer.line_end(line);
                        let scroll = e.view.scroll_y;
                        e.move_to(if scroll > px(0.) { end } else { start }, false, false);
                        (line, scroll)
                    })
                    .unwrap();
                redraw(w, &mut vcx);
                let before = w.update(&mut vcx, |e, _, _| top(e, line)).unwrap();
                w.update(&mut vcx, |e, _, _| e.insert("a", false)).unwrap();
                redraw(w, &mut vcx);
                w.update(&mut vcx, |e, _, _| {
                    let now = top(e, line);
                    assert!(
                        (now - before).abs() < 0.5,
                        "line {line} at {at:?}: {before} then {now}"
                    );
                })
                .unwrap();
            }
        }
    }

    /// An edit that starts above the caret's line holds the top line: the
    /// lines above stay, and the caret's moves up (found by the Neon
    /// review).
    #[gpui_kit::test]
    fn deleting_above_the_carets_line_holds_the_top_line(cx: &mut TestAppContext) {
        for nl in ["\n", "\r\n"] {
            let (w, mut vcx) = painted(cx, &format!("line{nl}{nl}").repeat(200));
            w.update(&mut vcx, |e, _, cx| {
                e.move_to(0, false, false);
                e.view.follow_caret = false;
                e.view.scroll_y = px(1000.);
                cx.notify();
            })
            .unwrap();
            redraw(w, &mut vcx);
            // Backspace onto the empty line above, then a selection from
            // the start of an earlier line.
            for back in [1, 4] {
                let before = w
                    .update(&mut vcx, |e, _, _| {
                        let l = e.view.layout.as_ref().unwrap();
                        let line = (l.lines[10].line..)
                            .find(|&l| e.buffer.line_end(l) > e.buffer.line_start(l))
                            .unwrap();
                        let at = e.buffer.line_start(line);
                        e.move_to(e.buffer.line_start(line - back), false, false);
                        e.move_to(at, true, false);
                        e.view.scroll_y
                    })
                    .unwrap();
                redraw(w, &mut vcx);
                w.update(&mut vcx, |e, _, _| e.delete(false)).unwrap();
                redraw(w, &mut vcx);
                let now = w.update(&mut vcx, |e, _, _| e.view.scroll_y).unwrap();
                assert_eq!(now, before, "{back} lines deleted, {nl:?}");
            }
        }
    }

    /// Typing that changes the lines above (closing a code fence stops
    /// them wrapping) holds the caret's line, not the top one.
    #[gpui_kit::test]
    fn typing_holds_the_carets_line_when_those_above_change(cx: &mut TestAppContext) {
        let para = "word and more text ".repeat(20);
        // A fence opened above the caret's line, which is one ~ short of
        // closing it.
        let mut doc = format!("{para}\n\n").repeat(39);
        doc.push_str(&format!("~~~\n{para}\n\n{para}\n\n~~"));
        let at = doc.len();
        doc.push_str(&format!("\n\n{para}").repeat(40));
        let (w, mut vcx) = painted(cx, &doc);
        w.update(&mut vcx, |e, _, _| e.move_to(at, false, false))
            .unwrap();
        redraw(w, &mut vcx);
        let y = |e: &Editor| {
            let l = e.view.layout.as_ref().unwrap();
            f32::from(px(l.geometry.y_of(e.buffer.line_of(e.view.caret))) - l.scroll_y)
        };
        let before = w.update(&mut vcx, |e, _, _| y(e)).unwrap();
        w.update(&mut vcx, |e, _, _| e.insert("~", false)).unwrap();
        redraw(w, &mut vcx);
        let now = w.update(&mut vcx, |e, _, _| y(e)).unwrap();
        assert!((now - before).abs() < 0.5, "{before} then {now}");
    }

    /// Neon: at the top of a Document, text pasted (or a line break typed)
    /// at its start stays in view: the top line's anchor stays before it.
    #[gpui_kit::test]
    fn text_inserted_at_the_top_line_start_stays_in_view(cx: &mut TestAppContext) {
        let doc = "line\n".repeat(200);
        let (w, mut vcx) = painted(cx, &doc);
        w.update(&mut vcx, |e, _, cx| {
            e.move_to(0, false, false);
            cx.notify();
        })
        .unwrap();
        redraw(w, &mut vcx);
        assert_eq!(
            w.update(&mut vcx, |e, _, _| e.view.scroll_y).unwrap(),
            px(0.)
        );
        for text in ["pasted\n".repeat(5), "\n".to_string()] {
            w.update(&mut vcx, |e, _, cx| {
                e.move_to(0, false, false);
                e.insert(&text, true);
                cx.notify();
            })
            .unwrap();
            redraw(w, &mut vcx);
            w.update(&mut vcx, |e, _, _| {
                assert_eq!(e.view.scroll_y, px(0.), "after inserting {text:?}");
                assert_eq!(e.view.layout.as_ref().unwrap().lines[0].line, 0);
            })
            .unwrap();
        }
    }

    /// PRD 3: Enter in a 50,000-line Document builds the estimated
    /// geometry again (a line came), in one O(lines) pass that costs a
    /// small part of a frame. (Parsing the edit is budgeted elsewhere.)
    #[gpui_kit::test]
    fn a_new_line_in_a_large_document_rebuilds_geometry_within_budget(cx: &mut TestAppContext) {
        let mut doc = String::new();
        for i in 0..5_000 {
            doc.push_str(&format!("## Section *{i}*\n\n"));
            for _ in 0..4 {
                doc.push_str(&"word ".repeat(50));
                doc.push_str("\n\n");
            }
        }
        assert!(doc.lines().count() >= 50_000);
        let (w, mut vcx) = painted(cx, &doc);
        w.update(&mut vcx, |e, _, cx| {
            e.move_to(doc.len() / 2, false, false);
            cx.notify();
        })
        .unwrap();
        redraw(w, &mut vcx);
        let budget = std::time::Duration::from_millis(if cfg!(debug_assertions) { 20 } else { 2 });
        let mut times = vec![];
        for _ in 0..9 {
            w.update(&mut vcx, |e, _, cx| {
                let before = e.geometry_rc();
                e.insert("\n", true);
                // The edit parsed (not timed here)...
                e.line_view(0);
                // ...then the geometry, as the next paint asks for it.
                let t = std::time::Instant::now();
                let after = e.geometry_rc();
                times.push(t.elapsed());
                assert!(!std::rc::Rc::ptr_eq(&before, &after), "built again");
                cx.notify();
            })
            .unwrap();
            vcx.run_until_parked();
        }
        times.sort();
        let median = times[times.len() / 2];
        eprintln!("geometry rebuilds: {times:?}");
        assert!(median < budget, "{median:?} (budget {budget:?})");
    }

    /// Revealing syntax at the caret widens a line, which may then wrap to
    /// more rows: the geometry follows what is painted.
    #[gpui_kit::test]
    fn revealed_syntax_rewraps_its_line(cx: &mut TestAppContext) {
        let doc = format!("{}\n\nend\n", "**bold** ".repeat(70));
        let (w, mut vcx) = painted(cx, &doc);
        let rows = |w: WindowHandle<Editor>, vcx: &mut VisualTestContext| {
            w.update(vcx, |e, _, _| {
                let l = e.view.layout.as_ref().unwrap();
                for pl in &l.lines {
                    assert_eq!(l.geometry.rows(pl.line), pl.rows.count().max(1));
                }
                rows_of(e, 0).len()
            })
            .unwrap()
        };
        let hidden = rows(w, &mut vcx);
        // A selection across the line reveals every token's delimiters.
        w.update(&mut vcx, |e, _, _| {
            e.move_to(0, false, false);
            e.move_to(e.buffer.line_end(0), true, false);
        })
        .unwrap();
        redraw(w, &mut vcx);
        let shown = rows(w, &mut vcx);
        assert!(shown > hidden, "{shown} rows with syntax, {hidden} without");
    }
}
