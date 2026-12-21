//! Drawing a row of a grid table, and the table's chrome: its scrollbar,
//! grips and `+` buttons.

use super::*;

/// A row of a grid table, as placed for this frame. Its cells are placed
/// from `left`, scrolled as the table is.
struct GridRow<'a> {
    line: usize,
    row: &'a TableRow,
    view: &'a LineView,
    cells: &'a [PaintedCell],
    /// What shows of the table: its text column's width of it, from as far
    /// as it is scrolled.
    left: Pixels,
    right: Pixels,
    top: Pixels,
    h: Pixels,
    /// The line's text, without the line break.
    start: usize,
    end: usize,
}

impl GridRow<'_> {
    /// The row among the table's: 0 is the header. None for the delimiter
    /// row.
    fn index(&self) -> Option<usize> {
        match self.row.kind {
            RowKind::Header => Some(0),
            RowKind::Body(i) => Some(i + 1),
            RowKind::Delimiter => None,
        }
    }

    /// Where cells' boxes are measured from.
    fn corner(&self) -> Point<Pixels> {
        point(self.left, self.top)
    }

    /// The display offset of `o`, kept within the line.
    fn disp(&self, o: usize) -> usize {
        self.view
            .disp_of(o.clamp(self.start, self.end) - self.start)
    }

    /// The display offset a range ending at `o` ends at.
    fn disp_end(&self, o: usize) -> usize {
        self.view
            .disp_end(o.clamp(self.start, self.end) - self.start)
    }

    /// The whole of cell `c`.
    fn cell_box(&self, c: &PaintedCell) -> Bounds<Pixels> {
        Bounds::new(point(self.left + c.x, self.top), size(c.w, self.h))
    }

    /// Where display offset `d` of cell `c` is, its row's top; None when it
    /// is out of what shows of the table.
    fn caret_at(&self, c: &PaintedCell, d: usize) -> Option<Point<Pixels>> {
        let (row, x) = c.position(d);
        let x = self.left + x;
        let y = self.top + px(LINE_H) * row as f32;
        (self.left <= x && x <= self.right).then(|| point(x, y))
    }
}

impl Drawing {
    /// Draw `line`, a row of a grid table laid out as `cells`.
    pub(super) fn table_row(
        &mut self,
        e: &mut Editor,
        s: &FrameView,
        line: usize,
        view: LineView,
        mut cells: Vec<PaintedCell>,
        window: &Window,
    ) {
        let Some(t) = &view.table else { return };
        let (total, max_x, scroll_x) = e.table_extent(t, window);
        for c in &mut cells {
            c.x -= scroll_x;
        }
        let left = s.text_left;
        let r = GridRow {
            line,
            row: t,
            view: &view,
            cells: &cells,
            left,
            right: (left + total - scroll_x).min(s.col_right),
            top: s.top(line),
            h: px(s.geometry.height(line)),
            start: e.buffer.line_start(line),
            end: e.buffer.line_end(line),
        };
        let shows = r.right - r.left;
        let (under_from, quads_from) = (self.layers.under.len(), self.layers.quads.len());
        table_quads(&r, &mut self.layers);
        self.cell_text(&r, scroll_x, max_x, window);
        self.table_box(e, &r, scroll_x, max_x);
        self.cell_marks(s, &r);
        self.cell_selection(s, &r);
        self.cell_carets(s, &r, e.view.caret);
        // Fills, rules and selections stop where the cells' text is cut off.
        for qs in [
            &mut self.layers.under[under_from..],
            &mut self.layers.quads[quads_from..],
        ] {
            clip_left(qs, r.left);
            clip_right(qs, r.right);
        }
        self.lines.push(PaintedLine {
            line,
            rows: Rows::default(),
            row_h: px(s.geometry.row_h(line)),
            view,
            wrap: None,
            indent: px(0.),
            cells,
            shows,
            side: None,
        });
    }

    /// The cells' text, faded into the row's own fill where there is more
    /// to scroll to.
    fn cell_text(&mut self, r: &GridRow, scroll_x: Pixels, max_x: Pixels, window: &Window) {
        for c in r.cells {
            let maths = r.view.maths_in(&c.disp);
            if !maths.is_empty() {
                let at = |i: usize| point(r.left + c.row_x(i), r.top + px(LINE_H) * i as f32);
                let cut = Some((r.left, r.right));
                let layers = &mut self.layers;
                paint_math(
                    maths,
                    &c.rows,
                    c.disp.start,
                    at,
                    px(LINE_H),
                    cut,
                    window,
                    layers,
                );
            }
            for (i, _, text) in c.rows.iter() {
                let at = point(r.left + c.row_x(i), r.top + px(LINE_H) * i as f32);
                let cut = Some((r.left, r.right));
                self.layers.lines.push((at, px(LINE_H), text.clone(), cut));
            }
        }
        let bg = match r.row.kind {
            RowKind::Delimiter => return,
            RowKind::Body(i) if i % 2 == 0 => pal().background,
            _ => pal().table_stripe,
        };
        if scroll_x < max_x {
            self.layers.over.push(cut_fade(r.right, r.top, r.h, bg));
        }
        if scroll_x > px(0.) {
            self.layers.over.push(cut_fade_left(r.left, r.top, r.h, bg));
        }
    }

    /// Add `r` to its table's box, a new one at the table's first row in
    /// view.
    fn table_box(&mut self, e: &Editor, r: &GridRow, scroll_x: Pixels, max_x: Pixels) {
        let (t, bottom) = (r.row, r.top + r.h);
        if self.tables.last().is_none_or(|b| b.lines != t.lines) {
            self.tables.push(TableBox {
                lines: t.lines.clone(),
                span_start: e.buffer.line_start(t.lines.start),
                left: r.left,
                right: r.right,
                top: r.top,
                bottom,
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
        let Some(b) = self.tables.last_mut() else {
            return;
        };
        b.bottom = bottom;
        if b.cols.is_empty() {
            let shown = |x: Pixels| (r.left + x).clamp(r.left, r.right);
            b.cols = r
                .cells
                .iter()
                .map(|c| (shown(c.x), shown(c.x + c.w)))
                .collect();
        }
        b.rows.extend(r.index().map(|i| (i, r.top, bottom)));
    }

    /// Find matches and Agent Edit tints: the part of each cell's text they
    /// cover.
    fn cell_marks(&mut self, s: &FrameView, r: &GridRow) {
        for ((m, tint), fades) in s.marks(r.start, r.end, true) {
            let (from, to) = (r.disp(m.start), r.disp_end(m.end));
            for c in r.cells {
                let (a, b) = (from.max(c.disp.start), to.min(c.disp.end));
                if a >= b {
                    continue;
                }
                for q in c.boxes(a, b, r.corner()) {
                    let shows = q.left() < r.right && q.right() > r.left;
                    self.tint_shown |= fades && shows && tint_shows(&q, &s.bounds);
                    self.layers.quads.push(fill(q, *tint));
                }
            }
        }
    }

    /// Selected cells, or in Reading Mode the selected text.
    fn cell_selection(&mut self, s: &FrameView, r: &GridRow) {
        let quads = &mut self.layers.quads;
        let cells = s
            .cell_sel
            .as_ref()
            .filter(|c| c.lines_start == r.row.lines.start)
            .filter(|c| r.index().is_some_and(|i| c.rows().contains(&i)));
        if let Some(sel) = cells {
            for c in sel.cols().filter_map(|c| r.cells.get(c)) {
                quads.push(fill(r.cell_box(c), pal().selection));
            }
        }
        // Reading Mode keeps tables as grids under any selection: each cell
        // shows its part of it, a cell the selection runs through whole.
        let sel = &s.sel;
        if !s.reading || sel.is_empty() || sel.start > r.end || r.start > sel.end {
            return;
        }
        let (from, to) = (r.disp(sel.start), r.disp_end(sel.end));
        for c in r.cells {
            let through = from <= c.disp.start
                && c.disp.end <= to
                && (from < c.disp.start || c.disp.end < to);
            let (a, b) = (from.max(c.disp.start), to.min(c.disp.end));
            if through {
                quads.push(fill(r.cell_box(c), pal().selection));
            } else if a < b {
                let boxes = c.boxes(a, b, r.corner());
                quads.extend(boxes.into_iter().map(|b| fill(b, pal().selection)));
            }
        }
    }

    /// What is in the caret's cell, if it is in `r`, and where dragged files
    /// would go.
    fn cell_carets(&mut self, s: &FrameView, r: &GridRow, caret: usize) {
        // The caret, and a selection or composition, are inside the caret's
        // cell: anything wider shows the table raw.
        let here = s.cell_cursor.filter(|(l, _)| *l == r.line);
        if let Some(c) = here.and_then(|(_, col)| r.cells.get(col)) {
            let disp = |o: usize| r.view.disp_of(o.saturating_sub(r.start));
            let boxes = |m: &Range<usize>| c.boxes(disp(m.start), disp(m.end), r.corner());
            let quads = &mut self.layers.quads;
            if !s.sel.is_empty() && !s.reading {
                quads.extend(boxes(&s.sel).into_iter().map(|b| fill(b, pal().selection)));
            }
            for b in s.marked.iter().flat_map(boxes) {
                quads.push(underline(b.left(), b.right(), b.bottom()));
            }
            if s.show_caret {
                // Out of what shows of the table, no caret.
                if let Some(at) = r.caret_at(c, disp(caret)) {
                    self.layers.caret = Some(caret_quad(at, px(LINE_H)));
                }
            }
        }
        if let Some(o) = s.drop_hint.filter(|o| (r.start..=r.end).contains(o)) {
            let d = r.view.disp_of(o - r.start);
            let cell = r
                .cells
                .iter()
                .find(|c| c.disp.start <= d && d <= c.disp.end);
            if let Some(at) = cell.and_then(|c| r.caret_at(c, d)) {
                self.layers.drop_caret = Some(drop_caret_quad(at, px(LINE_H)));
            }
        }
    }

    /// The tables' scrollbars, the grips and `+` buttons of the one under
    /// the pointer or holding the caret, and where a dragged grip would
    /// drop. `view` is the one drawn.
    pub(super) fn table_chrome(&mut self, e: &Editor, s: &FrameView, view: crate::views::ViewId) {
        let Layers { quads, over, .. } = &mut self.layers;
        for b in &mut self.tables {
            let dragged = e
                .view
                .grip_drag
                .as_ref()
                .filter(|g| g.lines_start == b.lines.start);
            b.place_bar(s.bounds.bottom());
            if let Some(w) = b.wide() {
                over.push(side_thumb(&w.bar, e.side_bar_hot(view, w.key)));
                self.wides.push(w);
            }
            b.place_chrome();
            if e.locked() {
                b.chrome.clear();
            }
            // The column grips and the `+` under the table reach onto the
            // lines above and below, which belong to other blocks: where
            // they would cover text or a checkbox, they are left out,
            // neither drawn nor hit.
            b.chrome.retain(|(ch, r)| {
                matches!(ch, Chrome::RowGrip(_) | Chrome::AddCol)
                    || !self.content.iter().any(|c| c.intersects(&r.dilate(px(2.))))
            });
            b.shown = b.caret_in || e.view.table_hover == Some(b.lines.start) || dragged.is_some();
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
                chrome_quads(ch, r, hot, quads);
            }
            let mark = dragged.and_then(|g| drop_mark(b, g));
            quads.extend(mark.map(|m| fill(m, pal().caret)));
        }
    }
}

/// The grid of table row `r`: stripes, borders and the header rule.
fn table_quads(r: &GridRow, layers: &mut Layers) {
    let (t, left, right, top, h) = (r.row, r.left, r.right, r.top, r.h);
    let row = |y0: Pixels, y1: Pixels, color: Rgba| {
        fill(
            Bounds::from_corners(point(left, y0), point(right, y1)),
            color,
        )
    };
    if t.kind == RowKind::Delimiter {
        layers.quads.push(row(top, top + h, pal().table_grid));
        return;
    }
    let striped = match t.kind {
        RowKind::Body(i) => i % 2 == 1,
        _ => true,
    };
    if striped {
        layers.under.push(row(top, top + h, pal().table_stripe));
    }
    if t.kind == RowKind::Header {
        layers.quads.push(row(top, top + px(1.), pal().table_grid));
    } else {
        layers
            .quads
            .push(row(top + h - px(1.), top + h, pal().table_grid));
    }
    let mut rule = |x: Pixels| {
        layers.quads.push(fill(
            Bounds::new(point(left + x, top), size(px(1.), h)),
            pal().table_grid,
        ))
    };
    for c in r.cells {
        rule(c.x);
    }
    if let Some(c) = r.cells.last() {
        rule(c.x + c.w - px(1.));
    }
}

/// Draw grip or button `ch` in `r`: `hot` while it is under the pointer or
/// dragged.
fn chrome_quads(ch: Chrome, r: Bounds<Pixels>, hot: bool, quads: &mut Vec<PaintQuad>) {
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
            for (w, h) in [(px(8.), px(2.)), (px(2.), px(8.))] {
                let at = point(c.x - w / 2., c.y - h / 2.);
                quads.push(fill(Bounds::new(at, size(w, h)), ink));
            }
        }
    }
}

/// The line across table `b` where the grip dragged as `g` would drop; None
/// back where it came from.
fn drop_mark(b: &TableBox, g: &crate::structure::GripDrag) -> Option<Bounds<Pixels>> {
    if g.to == g.from {
        return None;
    }
    let after = g.to > g.from;
    match g.axis {
        crate::structure::Axis::Row => b.rows.iter().find(|r| r.0 == g.to).map(|r| {
            let y = if after { r.2 } else { r.1 };
            Bounds::from_corners(point(b.left, y - px(1.)), point(b.right, y + px(1.)))
        }),
        crate::structure::Axis::Col => b.cols.get(g.to).map(|c| {
            let x = if after { c.1 } else { c.0 };
            Bounds::from_corners(point(x - px(1.), b.top), point(x + px(1.), b.bottom))
        }),
    }
}
