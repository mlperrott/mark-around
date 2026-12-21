//! What is under the pointer, and what clicks and drags do.

use super::*;

impl Editor {
    /// The painted line whose text is at window position `p`, and the row
    /// there, if one is painted there (not the image under a block image's
    /// text).
    pub(super) fn painted_line_at(&mut self, p: Point<Pixels>) -> Option<(&PaintedLine, usize)> {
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
    pub(super) fn task_at_point(&mut self, p: Point<Pixels>) -> Option<std::ops::Range<usize>> {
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
    pub(crate) fn char_at_point(&mut self, p: Point<Pixels>) -> Option<usize> {
        let left = self.view.layout.as_ref()?.text_left;
        let (pl, row) = self.painted_line_at(p)?;
        let mut x = p.x - left - pl.indent;
        if x < px(0.) {
            return None;
        }
        if let Some((scroll_x, shows)) = pl.side {
            // Past what shows of a code line scrolled sideways.
            if x >= shows {
                return None;
            }
            x += scroll_x;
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
    pub(super) fn table_col_at_point(&mut self, p: Point<Pixels>) -> Option<usize> {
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
            // On a picture: the start of its source, after a fence, but in
            // the picture's lines (`$$x$$` has just one).
            let last = d.lines.end.saturating_sub(1).max(d.lines.start);
            let first = (d.lines.start + 1).min(last).min(n_lines.saturating_sub(1));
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
        let mut x = (p.x - left - pl.indent).max(px(0.));
        if let Some((scroll_x, shows)) = pl.side {
            // In what shows of a code line scrolled sideways.
            x = x.min(shows) + scroll_x;
        }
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

    /// A blocked remote image's placeholder is at `p`.
    pub(crate) fn remote_button_at(&self, p: Point<Pixels>) -> bool {
        self.view
            .layout
            .as_ref()
            .is_some_and(|l| l.remote_buttons.iter().any(|b| b.contains(&p)))
    }

    /// The grip or `+` button at window position `p`: (its table's first
    /// line, the table's first byte, which one).
    ///
    /// Chrome is laid out for every table, shown or not, so a click that
    /// beats the hover repaint still lands: any point on it is near its
    /// table, so the pointer is over the table. None of it covers another
    /// block's text (see `Drawing::table_chrome`), so it takes no click
    /// meant for that.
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
        } else if on(b.open) {
            CodeHit::Open
        } else if on(b.wrap) {
            CodeHit::Wrap
        } else {
            CodeHit::Block
        };
        Some((b.block.start, hit))
    }

    /// `p` is on a Diagram whose source is hidden.
    pub(super) fn on_hidden_diagram(&self, p: Point<Pixels>) -> bool {
        self.view
            .layout
            .as_ref()
            .is_some_and(|l| l.hidden_diagram(p).is_some())
    }

    /// The start of the Diagram at `p`, its header row included, whose
    /// source is hidden.
    pub(crate) fn hidden_diagram_block(&self, p: Point<Pixels>) -> Option<usize> {
        let (block, _) = self.code_hover_at(p)?;
        let line = self.buffer.line_of(block);
        let l = self.view.layout.as_ref()?;
        l.diagrams
            .iter()
            .any(|d| d.hidden && d.lines.start == line)
            .then_some(block)
    }

    /// The first line of the grid table at or near window position `p`.
    pub(super) fn table_hover_at(&self, p: Point<Pixels>) -> Option<usize> {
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
    pub(super) fn chrome_click(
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
    pub(super) fn drag_grip(&mut self, p: Point<Pixels>) -> bool {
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
    pub(super) fn drop_grip(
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
    pub(crate) fn click(&mut self, p: Point<Pixels>, count: usize, extend: bool) {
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
