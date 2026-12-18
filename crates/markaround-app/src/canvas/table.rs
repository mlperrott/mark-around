//! Tables on the canvas: where one is painted, its grips and buttons, and
//! scrolling a wide one sideways.

use super::*;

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
pub(super) const CHROME_MARGIN: f32 = 20.0;
/// The width of the `+` that appends a row.
const ADD_ROW_W: f32 = 32.0;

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
    pub(super) caret_in: bool,
    /// How far the table is scrolled sideways, and can be: 0 when it fits.
    /// `left`, `right` and `cols` are what shows of it.
    pub(super) scroll_x: Pixels,
    pub(super) max_x: Pixels,
    /// Its scrollbar, under it, when it can be scrolled.
    pub(super) bar: Option<Scrollbar>,
}

/// The least of a column that must show for it to have a grip.
const GRIP_MIN_W: f32 = 14.0;

impl TableBox {
    /// The table's row count (its lines, less the delimiter row).
    fn row_count(&self) -> usize {
        self.lines.len() - 1
    }

    /// The (row, column) of the cell painted at `p`.
    pub(super) fn cell_at(&self, p: Point<Pixels>) -> Option<(usize, usize)> {
        if p.x < self.left || p.x >= self.right {
            return None;
        }
        let row = self.rows.iter().find(|r| r.1 <= p.y && p.y < r.2)?.0;
        let col = self.cols.iter().position(|c| p.x < c.1)?;
        Some((row, col))
    }

    /// Where a dragged row or column grip at `p` would drop: the body row
    /// or column under the pointer, or the nearest painted one.
    pub(super) fn drop_at(&self, axis: crate::structure::Axis, p: Point<Pixels>) -> Option<usize> {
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
    pub(super) fn place_bar(&mut self, view_bottom: Pixels) {
        if self.max_x <= px(0.) {
            return;
        }
        let y = self
            .bottom
            .min(view_bottom - px(SIDE_BAR_HIT))
            .max(self.top);
        self.bar = Some(side_bar(
            self.left,
            self.right,
            y,
            self.scroll_x,
            self.max_x,
        ));
    }

    /// What of it scrolls sideways, if it can.
    pub(super) fn wide(&self) -> Option<Wide> {
        Some(Wide {
            key: (Sideways::Table, self.span_start),
            left: self.left,
            right: self.right,
            top: self.top,
            bottom: self.bottom,
            max_x: self.max_x,
            bar: self.bar?,
        })
    }

    /// Lay out the grips and `+` buttons.
    pub(super) fn place_chrome(&mut self) {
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
            let gap = px(if self.bar.is_some() { SIDE_BAR_HIT } else { 3. });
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

impl Editor {
    /// How wide the table of grid row `t` is, how far it can be scrolled
    /// sideways (0 when it fits the text column), and how far it is.
    pub(super) fn table_extent(
        &mut self,
        t: &TableRow,
        window: &Window,
    ) -> (Pixels, Pixels, Pixels) {
        let total: f32 = table_columns(self, t, window).iter().sum();
        let max = px((total - self.view.column.width).max(0.));
        let key = table_key(self, t);
        let was = self.scrolled_to(key);
        // Scrolled further as raw text (`code.rs`) than the grid goes: the
        // grid shows as far as it goes, and keeps that.
        if was > max {
            self.scroll_side_to(key, max);
        }
        (px(total), max, was.min(max))
    }

    /// How far it is scrolled.
    pub(super) fn table_scroll(&mut self, t: &TableRow, window: &Window) -> Pixels {
        self.table_extent(t, window).2
    }

    /// Scroll the caret's table sideways, if it is wide, to bring the caret
    /// on `line`, as measured in `frame`, into view. True if it scrolled.
    pub(super) fn follow_caret_in_table(
        &mut self,
        line: usize,
        frame: &Frame,
        window: &Window,
    ) -> bool {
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
        let to = follow(x, px(self.view.column.width), was, max);
        if to == was {
            return false;
        }
        self.scroll_side_to(table_key(self, t), to);
        true
    }
}

/// The key of the table grid row `t` is in.
fn table_key(e: &Editor, t: &TableRow) -> BlockKey {
    (Sideways::Table, e.buffer.line_start(t.lines.start))
}
