//! Measuring lines: their rows at the wrap width, and the caret moves that
//! go by rows.

use super::*;

impl Editor {
    /// The width `line`'s text wraps at (`view` is its view), or None if it
    /// doesn't wrap: in rendered views, table rows (a grid's cells
    /// wrap by themselves), code blocks and block images' lines are kept
    /// whole.
    pub(crate) fn wrap_width(
        &mut self,
        line: usize,
        view: &LineView,
        window: &Window,
    ) -> Option<Pixels> {
        if view.table.is_some() {
            return None;
        }
        if self.view.mode.rendered()
            && ((view.code_block && !self.code_wraps(line, view))
                || self.in_table(line)
                || self.block_image_at(line).is_some())
        {
            return None;
        }
        Some((px(self.view.column.width) - indent(view, window)).max(px(1.)))
    }

    /// Line `line`, whose view is `view`, shaped and cut into rows.
    pub(crate) fn rows_for(&mut self, line: usize, view: &LineView, window: &Window) -> Rows {
        let shaped = shape(view, window);
        // A wrapped code block's later rows start under its line's
        // indentation; a list item's, under its text.
        let hang = if view.code_block && self.view.mode.rendered() {
            crate::wrap::indent(&view.display)
        } else {
            crate::wrap::hang_at(&view.display)
        };
        match self.wrap_width(line, view, window) {
            Some(w) => Rows::wrap(shaped, w, hang),
            None => Rows::single(shaped),
        }
    }

    /// `line`'s view and its text shaped as drawn: in rows, or in cells
    /// for a table row drawn as a grid.
    pub(super) fn shape_line(
        &mut self,
        line: usize,
        window: &Window,
    ) -> (LineView, Rows, Vec<PaintedCell>) {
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
    pub(super) fn measure(&mut self, line: usize, window: &Window, frame: &mut Frame) {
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

    /// The row and x of the caret on `line`, a grid row measured in
    /// `frame`, before its table is scrolled sideways.
    pub(super) fn caret_in_cells(&mut self, line: usize, frame: &Frame) -> Option<(usize, Pixels)> {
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

    /// Measure the lines in a view `view_h` tall, holding `keep` (or the
    /// top line, when that is out of view) where it is on screen: lines
    /// above it that change height move the scroll offset with them, as far
    /// as the Document's ends allow. Only these lines are shaped; the rest
    /// keep their estimates, so a resize costs no more in a long Document
    /// than in a short one. Measuring changes heights, which brings other
    /// lines into view: repeat until a pass measures nothing new, so every
    /// line then painted is measured. Each line is measured at most once a
    /// frame, so this ends.
    pub(super) fn measure_in_view(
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
    pub(super) fn caret_row(&mut self, line: usize, frame: &Frame) -> usize {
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
        let wrap = self.wrap_width(line, view, window);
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
        // As it shows, in a code block scrolled sideways.
        (
            row,
            indent(&view, window) + x - self.side_scroll(line, &view, rows.width(), window),
        )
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
        let wrap = self.wrap_width(line, &view, window);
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
        // The inverse of `point_at`: a caret scrolled out of view to the
        // left keeps its column.
        let scrolled = self.side_scroll(line, &view, rows.width(), window);
        let x = (x - indent(&view, window) + scrolled).max(px(0.));
        let d = rows.closest_index(row, x);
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
    pub(super) fn line_offset(&self, line: usize, buf: usize) -> usize {
        let text = self.buffer.line_text(line);
        let mut idx = buf.min(text.len());
        while !text.is_char_boundary(idx) {
            idx -= 1;
        }
        self.buffer.line_start(line) + idx
    }
}
