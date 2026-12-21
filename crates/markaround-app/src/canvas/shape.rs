//! Shaping a line view's text: whole lines, and the cells of a table row.

use super::*;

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

/// One painted line, kept for hit-testing.
pub(super) struct PaintedLine {
    pub(super) line: usize,
    /// Its text's rows (`wrap.rs`); none for a table row (its cells').
    pub(super) rows: Rows,
    /// The height of one row.
    pub(super) row_h: Pixels,
    pub(super) view: LineView,
    /// The width its rows were wrapped at (`Editor::wrap_width`).
    pub(super) wrap: Option<Pixels>,
    /// Where the text starts, past any quote bars.
    pub(super) indent: Pixels,
    /// A table row's cells; `rows` is then empty.
    pub(super) cells: Vec<PaintedCell>,
    /// How much of a table row's width shows: the rest is scrolled out.
    pub(super) shows: Pixels,
    /// A line of a code block that scrolls sideways: how far it is
    /// scrolled, and how much of it shows from where its text starts.
    pub(super) side: Option<(Pixels, Pixels)>,
}

/// One table cell as drawn. Positions are from the left of the text area.
pub(super) struct PaintedCell {
    /// The column's left edge and width.
    pub(super) x: Pixels,
    pub(super) w: Pixels,
    /// The cell's text, in rows; its offsets are from `disp.start`.
    pub(super) rows: Rows,
    /// Where each row starts, from `x` (after padding and alignment).
    lefts: Vec<Pixels>,
    /// The cell's text in the line view's display.
    pub(super) disp: Range<usize>,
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
    pub(super) fn row_x(&self, row: usize) -> Pixels {
        self.x + self.lefts.get(row).copied().unwrap_or(px(CELL_PAD))
    }

    /// The row and x of display offset `d`, or of the cell's nearest.
    pub(super) fn position(&self, d: usize) -> (usize, Pixels) {
        let d = d.clamp(self.disp.start, self.disp.end) - self.disp.start;
        let (row, x) = self.rows.position(d);
        (row, self.row_x(row) + x)
    }

    /// The display offset nearest `x` on `row` (or the last row).
    pub(super) fn closest(&self, row: usize, x: Pixels) -> usize {
        let row = row.min(self.rows.count().saturating_sub(1));
        let i = self.rows.closest_index(row, x - self.row_x(row));
        self.disp.start + i.min(self.disp.len())
    }

    /// What display range `a..b` of the cell's text covers, the cell's top
    /// left being `at`: a box on each of its rows.
    pub(super) fn boxes(&self, a: usize, b: usize, at: Point<Pixels>) -> Vec<Bounds<Pixels>> {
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
    pub(super) fn row_count(&self) -> usize {
        cells_rows(&self.cells).max(self.rows.count()).max(1)
    }

    /// `x` brought into what shows of a table row: a point beside a table
    /// scrolled sideways is not on a column that is scrolled out.
    pub(super) fn table_x(&self, x: Pixels) -> Pixels {
        x.min(self.shows - px(1.)).max(px(0.))
    }

    /// For a table row: the display offset nearest `x` (from the left of the
    /// text area) on row `row`, in the column under it. None for the
    /// delimiter row.
    pub(super) fn table_index_for_x(&self, row: usize, x: Pixels) -> Option<usize> {
        let x = self.table_x(x);
        Some(cell_under(&self.cells, x)?.closest(row, x))
    }

    /// For a table row: the display offset of the character drawn at `x` on
    /// row `row`.
    pub(super) fn table_char_at(&self, row: usize, x: Pixels) -> Option<usize> {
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
pub(super) fn cell_under(cells: &[PaintedCell], x: Pixels) -> Option<&PaintedCell> {
    cells.iter().find(|c| x < c.x + c.w).or(cells.last())
}

/// How many rows a table row with `cells` is drawn in: its tallest cell's.
pub(super) fn cells_rows(cells: &[PaintedCell]) -> usize {
    cells.iter().map(|c| c.rows.count()).max().unwrap_or(0)
}

/// Shape a line view: fonts, weights and colours from its runs, at its
/// heading's size.
pub(super) fn shape(view: &LineView, window: &Window) -> ShapedLine {
    let size = px(FONT_SIZE * heading_scale(view.heading));
    shape_runs(
        &view.display,
        &view.runs,
        &wide(&view.maths, 0),
        view.prose,
        size,
        window,
    )
}

/// The characters pictures of `maths` stand for, from display offset `from`,
/// and how wide each is.
fn wide(maths: &[crate::preview::MathAt], from: usize) -> Vec<(usize, Pixels)> {
    let at = |m: &crate::preview::MathAt| (m.disp - from, px(m.picture.width));
    maths.iter().map(at).collect()
}

/// How wide plain prose `text` is.
pub(super) fn prose_width(text: &str, window: &Window) -> Pixels {
    let runs = [(text.len(), RunStyle::default())];
    shape_runs(text, &runs, &[], true, px(FONT_SIZE), window).width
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
    let maths = wide(view.maths_in(&piece), piece.start);
    let mut runs = view.runs_in(piece);
    if header {
        runs.iter_mut().for_each(|r| r.1.bold = true);
    }
    shape_runs(text, &runs, &maths, true, px(FONT_SIZE), window)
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
    // Math does not break, however wide it is.
    for m in view.maths_in(&cell.disp) {
        word = word.max(m.picture.width.ceil());
    }
    (widest, word)
}

/// What the widths of cells holding math depend on besides their text: it is
/// drawn for this display, and may be drawn late.
fn math_key(e: &Editor) -> (u64, u32) {
    (e.late_math(), e.view.metrics.1.to_bits())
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
            for m in v.maths_in(&c.disp) {
                (m.disp, m.picture.width.to_bits()).hash(&mut h);
            }
        }
    } else {
        (false, header, e.buffer.line_text(line)).hash(&mut h);
    }
    math_key(e).hash(&mut h);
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
pub(crate) fn table_columns(e: &mut Editor, row: &TableRow, window: &Window) -> Vec<f32> {
    let fit = |w: &[(f32, f32)], avail| crate::wrap::fit_columns(w, 2.0 * CELL_PAD, avail);
    // Drops the widths kept when a footnote came or went.
    e.note_definitions();
    let key = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let caret = row.caret_line.map(|l| (l, row_key(e, l, row)));
        (row.key, caret, math_key(e)).hash(&mut h);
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
pub(super) fn lay_out_cells(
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
pub(super) fn cell_point(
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
pub(super) fn cell_holding(t: &TableRow, d: usize, caret_col: Option<usize>) -> Option<usize> {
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
pub(super) fn cell_index_for_x(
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
pub(super) fn run_color(st: RunStyle) -> Rgba {
    if st.math {
        // Its picture is drawn in its place.
        Rgba {
            a: 0.,
            ..pal().text
        }
    } else if st.image {
        pal().quote_text
    } else if let Some(kind) = st.alert {
        alert_color(kind)
    } else if st.dim {
        pal().faint
    } else if st.link || st.note {
        pal().link
    } else if let Some(role) = st.syntax {
        pal().syntax.of(role)
    } else if st.quote {
        pal().quote_text
    } else {
        pal().text
    }
}

/// Shape `text` with style `runs` (covering it) at font `size`. Each
/// character at a byte of `wide` stands for a picture, and is made as wide.
fn shape_runs(
    text: &str,
    runs: &[(usize, RunStyle)],
    wide: &[(usize, Pixels)],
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
    if !wide.is_empty() {
        // As a tab below: shaped as an em space, which any font has and
        // which is as many bytes long, then widened.
        let mut spaced = text.to_string();
        for &(at, _) in wide {
            let place = at..at + crate::preview::MATH_TEXT.len();
            if spaced.get(place.clone()) == Some(crate::preview::MATH_TEXT) {
                spaced.replace_range(place, "\u{2003}");
            }
        }
        let ts = window.text_system();
        let mut shaped = ts.shape_line(spaced.replace('\t', " ").into(), size, &runs, None);
        let layout: &mut std::sync::Arc<LineLayout> = &mut shaped;
        let mut widened = widen(layout, wide);
        if text.contains('\t') {
            widened = with_tab_stops(&widened, &tabs_in(text), tab_stop(&code, size, window));
        }
        *layout = std::sync::Arc::new(widened);
        shaped.text = text.to_string().into();
        return shaped;
    }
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
    let stop = tab_stop(&code, size, window);
    let layout: &mut std::sync::Arc<LineLayout> = &mut shaped;
    *layout = std::sync::Arc::new(with_tab_stops(layout, &tabs_in(text), stop));
    shaped.text = text.to_string().into();
    shaped
}

fn tabs_in(text: &str) -> Vec<usize> {
    text.match_indices('\t').map(|(i, _)| i).collect()
}

/// How far apart tab stops are at font `size`, in the code font `code`.
fn tab_stop(code: &SharedString, size: Pixels, window: &Window) -> Pixels {
    let ts = window.text_system();
    let code = ts.resolve_font(&font(code.clone()));
    let column = ts.advance(code, size, ' ').map_or(size * 0.6, |a| a.width);
    column * TAB_COLUMNS
}

/// `layout` with the glyph at each byte of `wide` made as wide as is said
/// there, and everything drawn to its right moved along, in whichever
/// direction the text runs.
fn widen(layout: &LineLayout, wide: &[(usize, Pixels)]) -> LineLayout {
    // The glyphs in the order they are drawn: (x, byte).
    let mut drawn: Vec<(Pixels, usize)> = layout
        .runs
        .iter()
        .flat_map(|r| r.glyphs.iter().map(|g| (g.position.x, g.index)))
        .collect();
    drawn.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    // What is drawn right of each x given moves by so much more.
    let mut moves: Vec<(Pixels, Pixels)> = vec![];
    for (i, &(x, byte)) in drawn.iter().enumerate() {
        let Ok(w) = wide.binary_search_by_key(&byte, |w| w.0) else {
            continue;
        };
        let end = drawn[i..]
            .iter()
            .map(|g| g.0)
            .find(|&n| n > x)
            .unwrap_or(layout.width);
        moves.push((x, wide[w].1 - (end - x)));
    }
    let shift = |x: Pixels| {
        let n = moves.partition_point(|m| m.0 < x);
        moves[..n].iter().fold(px(0.), |a, m| a + m.1)
    };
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
                        g.position.x += shift(g.position.x);
                        g
                    })
                    .collect(),
            ),
        })
        .collect();
    LineLayout {
        font_size: layout.font_size,
        width: layout.width + moves.iter().fold(px(0.), |a, m| a + m.1),
        ascent: layout.ascent,
        descent: layout.descent,
        runs,
        len: layout.len,
    }
}

/// Columns between tab stops: CommonMark's tab stop (spec 2.2), in the
/// code font's columns so Source Mode lines up as a plain-text editor's.
pub(super) const TAB_COLUMNS: f32 = 4.0;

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
pub(super) fn with_tab_stops(layout: &LineLayout, tabs: &[usize], stop: Pixels) -> LineLayout {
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

/// `text` in one colour, in the prose font, at the size of a code block's
/// language badge and copy button.
pub(super) fn shape_small(text: &str, color: Rgba, window: &Window) -> ShapedLine {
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
pub(super) fn shape_colored(text: &str, color: Rgba, window: &Window) -> ShapedLine {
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
