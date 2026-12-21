//! The Document's tables: where each is, its grid, and the cells of a line.

use super::*;
use crate::tables::{CellView, TableModel, TableRow};

/// A top-level table block.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct TableSpan {
    /// From the start of its first line to the end of its last.
    pub(super) span: Range<usize>,
    pub(super) lines: Range<usize>,
    /// None when it can't be drawn as a grid: it is shown as raw text.
    pub(super) model: Option<Rc<TableModel>>,
}

/// The top-level tables among `blocks`, each from the start of its first
/// line to the end of its last, with its grid model when `markaround-table`
/// reads it as a table covering every line. `reuse` may give a model
/// already built for a span and line count.
fn read_tables(
    blocks: &[markaround_syntax::Block],
    buffer: &markaround_text::Buffer,
    reuse: impl Fn(&Range<usize>, usize) -> Option<Rc<TableModel>>,
) -> Vec<TableSpan> {
    blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Table)
        .map(|b| {
            let first = buffer.line_of(b.range.start);
            let last = buffer.line_of(b.range.end.saturating_sub(1).max(b.range.start));
            let span = buffer.line_start(first)..buffer.line_end(last);
            let n = last + 1 - first;
            let model = reuse(&span, n).or_else(|| {
                buffer
                    .slice(span.clone())
                    .and_then(|t| TableModel::build(&t))
                    .filter(|m| m.lines.len() == n)
                    .map(Rc::new)
            });
            TableSpan {
                span,
                lines: first..last + 1,
                model,
            }
        })
        .collect()
}

/// A table drawn as a grid.
pub(crate) struct GridTable {
    /// From the start of its first line to the end of its last; the
    /// model's offsets are from `span.start`.
    pub span: Range<usize>,
    pub lines: Range<usize>,
    pub model: Rc<TableModel>,
}

impl LiveState {
    /// `line` is in a top-level table, as of the last refresh.
    pub(crate) fn in_table(&self, line: usize) -> bool {
        let i = self.tables.partition_point(|t| t.lines.end <= line);
        self.tables.get(i).is_some_and(|t| t.lines.start <= line)
    }
}

impl Editor {
    /// The tables (a range of indices into `tables`) shown as raw text:
    /// those a selection or IME composition reaches into, unless it stays
    /// inside one cell. A caret alone leaves a table drawn as a grid, for
    /// Cell Edits.
    pub(super) fn raw_tables(&self) -> Range<usize> {
        if self.view.mode == ViewMode::Reading {
            return 0..0;
        }
        let sel = self.sel();
        let (lo, hi) = match &self.view.marked {
            Some(m) => (sel.start.min(m.start), sel.end.max(m.end)),
            None => (sel.start, sel.end),
        };
        if lo == hi {
            return 0..0;
        }
        let t = &self.live.tables;
        let a = t.partition_point(|t| t.span.end < lo);
        let b = t.partition_point(|t| t.span.start <= hi).max(a);
        let in_one_cell = b == a + 1
            && t[a].model.as_ref().is_some_and(|m| {
                let at = |o: usize| o.checked_sub(t[a].span.start);
                let (Some(l), Some(h)) = (at(lo), at(hi)) else {
                    return false;
                };
                let Some((row, col)) = m.table.cell_at(l) else {
                    return false;
                };
                m.table
                    .cell_extent(row, col)
                    .is_some_and(|x| x.start <= l && h <= x.end)
            });
        if in_one_cell {
            0..0
        } else {
            a..b
        }
    }

    /// The grid table holding byte `offset` (its span, ends included).
    /// None in Source Mode, or when the table is shown as raw text.
    pub(crate) fn grid_table_at(&mut self, offset: usize) -> Option<GridTable> {
        if !self.view.mode.rendered() {
            return None;
        }
        self.refresh_live();
        let tables = &self.live.tables;
        let i = tables.partition_point(|t| t.span.end < offset);
        let t = tables.get(i).filter(|t| t.span.start <= offset)?;
        if self.raw_tables().contains(&i) {
            return None;
        }
        Some(GridTable {
            span: t.span.clone(),
            lines: t.lines.clone(),
            model: t.model.clone()?,
        })
    }

    /// `line` is in a table, grid or raw. False in Source Mode.
    pub(crate) fn in_table(&mut self, line: usize) -> bool {
        if !self.view.mode.rendered() {
            return false;
        }
        self.refresh_live();
        self.live.in_table(line)
    }

    /// The lines of the table, grid or raw, `line` is in. None in Source
    /// Mode.
    pub(crate) fn table_lines_of(&mut self, line: usize) -> Option<Range<usize>> {
        if !self.view.mode.rendered() {
            return None;
        }
        self.refresh_live();
        let t = &self.live.tables;
        let i = t.partition_point(|t| t.lines.end <= line);
        t.get(i)
            .filter(|t| t.lines.start <= line)
            .map(|t| t.lines.clone())
    }

    /// Byte `offset` is on the delimiter row of a table, grid or raw,
    /// which holds no cell: text put there would break the table. False in
    /// Source Mode, which keeps no tables.
    pub(crate) fn in_delimiter_row(&mut self, offset: usize) -> bool {
        if !self.view.mode.rendered() {
            return false;
        }
        self.refresh_live();
        let tables = &self.live.tables;
        let i = tables.partition_point(|t| t.span.end < offset);
        tables
            .get(i)
            .filter(|t| t.span.start <= offset)
            .is_some_and(|t| self.buffer.line_of(offset) == t.lines.start + 1)
    }

    /// The span of the table, grid or raw, that byte `offset` is strictly
    /// inside (not at its first byte or its end). None in Source Mode.
    pub(crate) fn table_span_around(&mut self, offset: usize) -> Option<Range<usize>> {
        if !self.view.mode.rendered() {
            return None;
        }
        self.refresh_live();
        let tables = &self.live.tables;
        let i = tables.partition_point(|t| t.span.end <= offset);
        let t = tables.get(i).filter(|t| t.span.start < offset)?;
        Some(t.span.clone())
    }

    /// The cell (row, column) a caret at `caret` in table `t` (whose first
    /// byte is at `start`) is in. None on the delimiter row.
    pub(crate) fn cell_of(
        &self,
        m: &TableModel,
        start: usize,
        caret: usize,
    ) -> Option<(usize, usize)> {
        let (row, col) = m.table.cell_at(caret.checked_sub(start)?)?;
        // A missing cell the offset can't name on its own.
        match self.view.cell_hint {
            Some((at, c))
                if at == caret && c < m.table.cols() && m.table.cell_extent(row, c).is_none() =>
            {
                Some((row, c))
            }
            _ => Some((row, col)),
        }
    }

    /// The top-level tables are kept (some view draws them), so `tables_now`
    /// need not read them.
    pub(crate) fn tables_kept(&mut self) -> bool {
        self.refresh_live();
        self.live.drawing
    }

    /// The top-level tables as the text is now, each with its grid model
    /// when it has one, in every View Mode (Find and Replace routes a match
    /// in one through a Cell Edit, `find.rs`). Those kept for drawing when
    /// some view is rendered; otherwise read where the block index says.
    pub(crate) fn tables_now(&mut self) -> Vec<(Range<usize>, Option<Rc<TableModel>>)> {
        self.refresh_live();
        let read;
        let tables = if self.live.drawing {
            &self.live.tables
        } else {
            read = read_tables(self.live.blocks.blocks(), &self.buffer, |_, _| None);
            &read
        };
        tables
            .iter()
            .map(|t| (t.span.clone(), t.model.clone()))
            .collect()
    }

    /// Read every top-level table block again.
    pub(super) fn rebuild_tables(&mut self) {
        self.rebuild_tables_after(None);
    }

    /// Find the top-level tables again after the block index changed.
    /// With `edit` (start, removed length, inserted length), a table whose
    /// span the edit did not touch keeps its model when it is found again
    /// at the same (shifted) span: its bytes are the same, and a model's
    /// offsets are relative to its span. Anything else is read again.
    pub(super) fn rebuild_tables_after(&mut self, edit: Option<(usize, usize, usize)>) {
        let mut kept: HashMap<usize, (usize, Rc<TableModel>)> = HashMap::new();
        if let Some((start, removed, inserted)) = edit {
            for t in &self.live.tables {
                let Some(m) = &t.model else { continue };
                let span = if t.span.end < start {
                    t.span.clone()
                } else if t.span.start > start + removed {
                    t.span.start - removed + inserted..t.span.end - removed + inserted
                } else {
                    continue;
                };
                kept.insert(span.start, (span.end, m.clone()));
            }
        }
        self.live.tables = read_tables(self.live.blocks.blocks(), &self.buffer, |span, n| {
            kept.get(&span.start)
                .filter(|(end, m)| *end == span.end && m.lines.len() == n)
                .map(|(_, m)| m.clone())
        });
        self.view.geometry_key = None;
        self.live.generation += 1;
    }

    /// The table row `line` is drawn as, if it is in a table shown as a
    /// grid. `v` is the line's view.
    pub(super) fn table_row(&self, line: usize, v: &LineView) -> Option<TableRow> {
        let tables = &self.live.tables;
        let i = tables.partition_point(|t| t.lines.end <= line);
        let t = tables.get(i).filter(|t| t.lines.start <= line)?;
        if self.raw_tables().contains(&i) {
            return None;
        }
        let m = t.model.as_ref()?;
        let tl = m.lines.get(line - t.lines.start)?;
        let caret = self.view.caret;
        // Reading Mode reveals nothing, in tables too.
        let in_table =
            t.span.start <= caret && caret <= t.span.end && self.view.mode != ViewMode::Reading;
        let caret_line = in_table.then(|| self.buffer.line_of(caret));
        // The caret's cell is drawn up to the caret, which may be in
        // whitespace just typed after its text, and up to the end of a
        // selection or composition (which stay inside the cell, or the
        // table is shown raw).
        let reach = self
            .sel()
            .end
            .max(self.view.marked.as_ref().map_or(0, |m| m.end))
            .max(caret);
        let caret_cell = match self.cell_of(m, t.span.start, caret) {
            Some((row, col)) if in_table && caret_line == Some(line) => m
                .table
                .cell_extent(row, col)
                .map(|x| t.span.start + x.end)
                .filter(|&end| caret <= end)
                .map(|end| (col, reach.min(end))),
            _ => None,
        };
        let line_start = self.buffer.line_start(line);
        let cells = tl
            .cells
            .iter()
            .zip(&m.aligns)
            .enumerate()
            .map(|(col, (c, &align))| CellView {
                disp: match c {
                    Some(r) => {
                        let mut end = r.end;
                        if let Some((_, reach)) = caret_cell.filter(|c| c.0 == col) {
                            end = end.max(reach.saturating_sub(line_start));
                        }
                        v.disp_of(r.start)..v.disp_of(end)
                    }
                    None => v.display.len()..v.display.len(),
                },
                align,
            })
            .collect();
        Some(TableRow {
            kind: tl.kind,
            cells,
            key: m.key,
            lines: t.lines.clone(),
            cols: m.aligns.len(),
            caret_line,
        })
    }
}
