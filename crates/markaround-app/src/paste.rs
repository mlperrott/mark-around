//! Smart paste (PRD 4.4) and the CSV/TSV to Table command (PRD 4.5).
//!
//! Tabular text (TSV from a spreadsheet, or CSV; `markaround_table::tabular`
//! says what counts) pasted in Live Preview:
//!
//! * outside a table, becomes a new GFM table on its own block, the first
//!   row its header, in the padded form the Insert tab's grid picker
//!   writes, in the Document's line endings;
//! * in a grid table's cell (or a block of selected cells), fills cells
//!   spreadsheet-style from that cell (or the block's top-left one). A
//!   block that fits is Cell Edits on the rows it touches; one that does
//!   not is one Structural Table Edit growing the table, which asks first
//!   if it would drop Overflow Cells.
//!
//! Either way it is one undo step, and every byte outside the edit stays as
//! it was (ADR-0002). Plain paste (Ctrl+Shift+V, Cmd+Shift+V on macOS)
//! inserts the text as it is, as does any paste in Source Mode or into a
//! code, HTML or math block, where text is text.

use crate::live::ViewMode;
use crate::structure::Outcome;
use crate::Editor;
use markaround_syntax::BlockKind;
use markaround_table::tabular::{self, Grid, Mode};
use markaround_table::{EditError, Structural, Table};
use std::ops::Range;

/// The most text CSV/TSV to Table looks at (and so the Ribbon, to say
/// whether it can).
const CONVERT_MAX: usize = 4 << 20;

impl Editor {
    /// Paste `text` at the selection: as a table or into table cells when
    /// it is tabular, unless `plain`. `Confirm(n)` when growing a table
    /// would drop `n` Overflow Cells: the edit is held for the user.
    pub(crate) fn paste_text(&mut self, text: &str, plain: bool) -> Outcome {
        if self.read_only.is_some() {
            return Outcome::Refused;
        }
        self.end_composition();
        if !plain && self.live.mode == ViewMode::Live {
            if let Some(done) = self.paste_in_table(text) {
                return done;
            }
            if let Some(done) = self.paste_as_table(text) {
                return done;
            }
        }
        self.insert(text, true);
        Outcome::Done
    }

    /// Tabular text into a grid table's cells, from the caret's cell or the
    /// top-left of the selected block. None when the caret is not in a grid
    /// table, or the text belongs in one cell.
    fn paste_in_table(&mut self, text: &str) -> Option<Outcome> {
        let (g, rows, cols, _) = self.table_target()?;
        let block = tabular::cell_block(text)?;
        let (h, w) = (block.len(), block.first().map_or(0, Vec::len));
        if h == 0 || w == 0 {
            return None;
        }
        let one = h == 1 && w == 1;
        if one && self.cell_selection().is_none() {
            // A spreadsheet's single cell: its text at the caret.
            let cell = block.into_iter().flatten().next().unwrap_or_default();
            self.insert(&cell, true);
            return Some(Outcome::Done);
        }
        let at = (rows.start, cols.start);
        let last = (at.0 + h - 1, at.1 + w - 1);
        let select = (!one).then(|| (at.0..at.0 + h, at.1..at.1 + w));
        let base = g.span.start;
        match g.model.table.fill_cells(at, &block) {
            Ok(patches) => {
                self.apply_row_patches(base, &patches);
                self.place_in_cell(base, last);
                if let Some((r, c)) = select {
                    self.select_cells(base, r, c);
                }
                Some(Outcome::Done)
            }
            Err(EditError::OutOfRange) => Some(self.apply_structural(
                g.span,
                Structural::Fill { at, cells: block },
                last,
                select,
                false,
            )),
            Err(EditError::DropsOverflow(_)) => Some(Outcome::Refused),
        }
    }

    /// Tabular text outside a table: a new table on its own block, in place
    /// of the selection, or at the caret as Insert Table puts one. None
    /// when the text is not a table, or the caret is in code, HTML or math.
    fn paste_as_table(&mut self, text: &str) -> Option<Outcome> {
        let grid = tabular::detect(text, Mode::Paste)?;
        let sel = self.sel();
        let literal = |e: &mut Self, p: usize| {
            matches!(
                e.block_around(p).and_then(|b| b.1),
                Some(BlockKind::CodeBlock | BlockKind::Html | BlockKind::MathBlock)
            )
        };
        if literal(self, sel.start) || literal(self, sel.end) {
            return None;
        }
        let eol = self.buffer.line_ending().as_str();
        let table = Table::from_cells(&grid, eol)?;
        let start = if sel.is_empty() {
            self.insert_table_block(&table, true)?
        } else {
            self.replace_with_block(sel, &table)?
        };
        self.buffer.commit_group();
        self.place_in_cell(start, last_cell(&grid));
        Some(Outcome::Done)
    }

    /// Replace `range` with `block` (a block's text, without a final line
    /// break) so it stands on lines of its own: a line break and a blank
    /// line before and after it where text shares its line, or a blank
    /// line where a neighbouring line has text. A line break ending
    /// `range` is kept, and whitespace alone beside it on its lines goes
    /// with it. Returns where the block starts; the undo group is left
    /// open for the caller to close.
    fn replace_with_block(&mut self, range: Range<usize>, block: &str) -> Option<usize> {
        let eol = self.buffer.line_ending().as_str();
        let text = self.buffer.slice(range.clone())?;
        let mut r = range;
        if text.ends_with("\r\n") {
            r.end -= 2;
        } else if text.ends_with(['\n', '\r']) {
            r.end -= 1;
        }
        let (first, last) = (self.buffer.line_of(r.start), self.buffer.line_of(r.end));
        let (ls, le) = (self.buffer.line_start(first), self.buffer.line_end(last));
        let blank = |e: &Self, l: usize| e.buffer.line_text(l).trim().is_empty();
        let before = self.buffer.slice(ls..r.start)?;
        let after = self.buffer.slice(r.end..le)?;
        let lead = if !before.trim().is_empty() {
            2
        } else {
            r.start = ls;
            usize::from(first > 0 && !blank(self, first - 1))
        };
        let trail = if !after.trim().is_empty() {
            2
        } else {
            r.end = le;
            usize::from(last + 1 < self.buffer.len_lines() && !blank(self, last + 1))
        };
        let lead = eol.repeat(lead);
        let with = format!("{lead}{block}{}", eol.repeat(trail));
        let start = r.start + lead.len();
        self.replace_raw(r, &with, true)?;
        Some(start)
    }

    /// What CSV/TSV to Table would convert: the selection, or else the
    /// paragraph at the caret, and the cells it reads as. None outside
    /// that, in a table cell, or when the text is not tabular.
    fn convert_target(&mut self) -> Option<(Range<usize>, Grid)> {
        if self.read_only.is_some() || self.cell_cursor().is_some() {
            return None;
        }
        let sel = self.sel();
        let range = if sel.is_empty() {
            let (r, kind) = self.block_around(self.caret)?;
            if !matches!(kind, None | Some(BlockKind::Paragraph)) {
                return None;
            }
            r
        } else {
            sel
        };
        if range.len() > CONVERT_MAX {
            return None;
        }
        let text = self.buffer.slice(range.clone())?;
        Some((range, tabular::detect(&text, Mode::Convert)?))
    }

    /// Whether CSV/TSV to Table can run here, for the Ribbon. Cached until
    /// the selection, the View Mode or the text changes.
    pub(crate) fn can_convert_to_table(&mut self) -> bool {
        let key = (self.anchor, self.caret, self.live.mode);
        if let Some((k, ok)) = self.format_cache.convertible {
            if k == key {
                return ok;
            }
        }
        let ok = self.convert_target().is_some();
        self.format_cache.convertible = Some((key, ok));
        ok
    }

    /// CSV/TSV to Table: the selection (or the paragraph at the caret) as
    /// a table, its first row the header, on its own block. One undo step;
    /// the caret goes to the first header cell. False when there is
    /// nothing tabular to convert.
    pub(crate) fn csv_to_table(&mut self) -> bool {
        self.end_composition();
        let Some((range, grid)) = self.convert_target() else {
            return false;
        };
        let eol = self.buffer.line_ending().as_str();
        let Some(table) = Table::from_cells(&grid, eol) else {
            return false;
        };
        let Some(start) = self.replace_with_block(range, &table) else {
            return false;
        };
        self.buffer.commit_group();
        self.place_in_cell(start, (0, 0));
        true
    }
}

/// The bottom-right cell of a table made from `grid`.
fn last_cell(grid: &Grid) -> (usize, usize) {
    let w = grid.iter().map(Vec::len).max().unwrap_or(1);
    (grid.len().saturating_sub(1), w.saturating_sub(1))
}
