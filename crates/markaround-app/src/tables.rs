//! Live Preview tables: which lines of a table block are its header,
//! delimiter and body rows, and where each visible cell's text is on its
//! line. Built from `markaround-table`'s grid model, which also makes the
//! Cell Edits (`cells.rs`). Pure logic, so it is tested without a window.

use markaround_table::{Align, Table};
use std::hash::{Hash, Hasher};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowKind {
    Header,
    Delimiter,
    /// A body row; the index counts body rows from 0 (for striping).
    Body(usize),
}

/// One line of a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TableLine {
    pub kind: RowKind,
    /// Each visible cell's text, in line offsets; `None` for a missing
    /// cell. Empty for the delimiter row. Overflow Cells are not listed.
    pub cells: Vec<Option<Range<usize>>>,
}

/// A table block as Live Preview draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TableModel {
    pub aligns: Vec<Align>,
    /// One per line of the block, in order.
    pub lines: Vec<TableLine>,
    /// A hash of the table's text, so measurements made from that text
    /// (column widths) are looked up by content and can never be stale.
    pub key: u64,
    /// The grid model, in offsets from the table's first byte.
    pub table: Table,
}

impl TableModel {
    /// The model of a table block whose `text` runs from the start of its
    /// first line to the end of its last. None when `markaround-table`
    /// does not read it as a table that covers every line, so it is shown
    /// as raw text rather than drawn wrong.
    pub(crate) fn build(text: &str) -> Option<Self> {
        let t = Table::parse(text)?;
        let delim = t.delimiter_line();
        let mut lines = vec![];
        let mut pos = 0;
        let mut row = 0;
        for l in text.split_inclusive('\n') {
            let line = TableLine {
                kind: RowKind::Header,
                cells: vec![],
            };
            let line = if pos == delim.start {
                TableLine {
                    kind: RowKind::Delimiter,
                    ..line
                }
            } else {
                // Rows come in line order; a line that is not the next row
                // (a blank line) means the parsers disagree.
                let r = t.row_line(row).filter(|r| r.start == pos)?;
                let cells = (0..t.cols())
                    .map(|c| {
                        t.cell_range(row, c)
                            .map(|x| x.start - r.start..x.end - r.start)
                    })
                    .collect();
                let kind = if row == 0 {
                    RowKind::Header
                } else {
                    RowKind::Body(row - 1)
                };
                row += 1;
                TableLine { kind, cells }
            };
            lines.push(line);
            pos += l.len();
        }
        if row != t.rows() || lines.get(1).map(|l| l.kind) != Some(RowKind::Delimiter) {
            return None;
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        Some(Self {
            aligns: t.aligns.clone(),
            lines,
            key: h.finish(),
            table: t,
        })
    }
}

/// A table line as drawn: the cells of its row, in display offsets of the
/// line's view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TableRow {
    pub kind: RowKind,
    pub cells: Vec<CellView>,
    /// The table's content key, for its column widths.
    pub key: u64,
    /// The table's lines, so its columns can be measured.
    pub lines: Range<usize>,
    /// The table's column count (the delimiter row has no cells).
    pub cols: usize,
    /// The line holding the caret, when it is in this table: its inline
    /// syntax may be revealed, which changes the column widths.
    pub caret_line: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CellView {
    /// The cell's text in the line view's display; empty for a missing or
    /// empty cell.
    pub disp: Range<usize>,
    pub align: Align,
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;

    #[test]
    fn lines_map_to_rows_and_cells() {
        let s = "| a | **b** |\r\n|:--|--:|\r\n| 1 |\r\n| x | y | z |";
        let m = TableModel::build(s).unwrap();
        assert_eq!(m.aligns, [Align::Left, Align::Right]);
        let kinds: Vec<_> = m.lines.iter().map(|l| l.kind).collect();
        assert_eq!(
            kinds,
            [
                RowKind::Header,
                RowKind::Delimiter,
                RowKind::Body(0),
                RowKind::Body(1)
            ]
        );
        let line = |i: usize| s.split_inclusive('\n').nth(i).unwrap();
        let cell = |i: usize, c: usize| m.lines[i].cells[c].clone().map(|r| &line(i)[r]);
        assert_eq!(cell(0, 1), Some("**b**"));
        assert_eq!(cell(2, 0), Some("1"));
        assert_eq!(cell(2, 1), None, "a missing cell");
        // The Overflow Cell `z` is not drawn.
        assert_eq!(m.lines[3].cells.len(), 2);
        assert!(m.lines[1].cells.is_empty());
    }

    #[test]
    fn what_the_parser_cannot_place_is_left_raw() {
        assert!(TableModel::build("| a |\n|---|\n\n| b |\n").is_none());
        assert!(TableModel::build("| a |\n| b |\n").is_none());
        assert!(TableModel::build("| a |\n").is_none());
        // The key follows the text.
        let a = TableModel::build("| a |\n|---|\n").unwrap();
        let b = TableModel::build("| b |\n|---|\n").unwrap();
        assert_ne!(a.key, b.key);
    }
}
