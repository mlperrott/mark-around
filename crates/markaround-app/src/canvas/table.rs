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

/// How far each wide table of a view is scrolled sideways. A table is known
/// by its first byte, carried through edits.
#[derive(Debug, Default)]
pub(crate) struct TableScrolls {
    /// The text `at` is in.
    pub(super) revision: u64,
    pub(super) at: Vec<(usize, Pixels)>,
}

/// A wide table's scrollbar thumb being dragged: in which view, which table
/// (its first byte), from where, how far it was scrolled then, and how far
/// it scrolls for each pixel the thumb moves.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TableBarDrag {
    pub view: crate::views::ViewId,
    pub(super) span_start: usize,
    from_x: Pixels,
    pub(super) scroll_x: Pixels,
    per_px: f32,
}

/// The height of a wide table's scrollbar, and the room it takes under the
/// table, all of which can be pressed.
pub(super) const TABLE_BAR_H: f32 = 5.0;
const TABLE_BAR_HIT: f32 = 9.0;
/// How near a wide table's edge the caret may get before it scrolls.
const TABLE_MARGIN: f32 = 40.0;
/// The least of a column that must show for it to have a grip.
const GRIP_MIN_W: f32 = 14.0;

impl TableBox {
    /// The table's row count (its lines, less the delimiter row).
    pub(super) fn row_count(&self) -> usize {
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
        let at = if max > px(0.) {
            self.scrolled_to(self.buffer.line_start(t.lines.start))
                .min(max)
        } else {
            px(0.)
        };
        (px(total), max, at)
    }

    /// How far it is scrolled.
    pub(super) fn table_scroll(&mut self, t: &TableRow, window: &Window) -> Pixels {
        self.table_extent(t, window).2
    }

    /// How far the table starting at byte `start` was last scrolled, which
    /// may be further than it now goes. A painted `TableBox` says how far it
    /// was when drawn: several events can come between two paints.
    pub(super) fn scrolled_to(&mut self, start: usize) -> Pixels {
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
    pub(super) fn scroll_table_to(&mut self, start: usize, x: Pixels) {
        self.carry_table_scrolls();
        let at = &mut self.view.table_scrolls.at;
        at.retain(|s| s.0 != start);
        if x > px(0.) {
            at.push((start, x));
        }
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
        let w = px(self.view.column.width);
        let margin = px(TABLE_MARGIN).min(w / 4.);
        let to = was.max(x + margin - w).min(x - margin).clamp(px(0.), max);
        if to == was {
            return false;
        }
        self.scroll_table_to(self.buffer.line_start(t.lines.start), to);
        true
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
    pub(super) fn wheel_table(&mut self, p: Point<Pixels>, dx: Pixels) -> bool {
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
    pub(super) fn table_bar_down(&mut self, view: crate::views::ViewId, p: Point<Pixels>) -> bool {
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
    pub(super) fn drag_table_bar(&mut self, p: Point<Pixels>) -> bool {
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
}
