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

/// The most text the Ribbon reads, on every caret move, to say whether
/// CSV/TSV to Table can run. Past it the button is enabled, and the
/// command decides when it runs.
const RIBBON_SCAN: usize = 64 << 10;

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
        // Text as it is: its own undo step, which typing after it does
        // not join.
        self.insert(text, true);
        self.buffer.commit_group();
        Outcome::Done
    }

    /// `range` starts or ends strictly inside a table (grid or raw) that
    /// it does not hold whole: a table put there would split it.
    fn splits_table(&mut self, range: &Range<usize>) -> bool {
        [range.start, range.end].into_iter().any(|p| {
            self.table_span_around(p)
                .is_some_and(|t| !(range.start <= t.start && t.end <= range.end))
        })
    }

    /// Tabular text into a grid table's cells, from the caret's cell or the
    /// top-left of the selected block. None when the caret is not in a grid
    /// table, or the text belongs in one cell.
    fn paste_in_table(&mut self, text: &str) -> Option<Outcome> {
        let (g, rows, cols, _) = self.table_target()?;
        let selected = self.cell_selection().is_some();
        // Text for one cell over a block of selected cells fills its
        // top-left one, as a spreadsheet does.
        let block =
            tabular::cell_block(text).or_else(|| selected.then(|| vec![vec![text.to_string()]]))?;
        let (h, w) = (block.len(), block.first().map_or(0, Vec::len));
        if h == 0 || w == 0 {
            return None;
        }
        let one = h == 1 && w == 1;
        if one && !selected {
            // A spreadsheet's single cell: its text at the caret.
            let cell = block.into_iter().flatten().next().unwrap_or_default();
            self.insert(&cell, true);
            self.buffer.commit_group();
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
            // A fill that fits is Cell Edits, never refused for these.
            Err(EditError::DropsOverflow(_) | EditError::NoChange) => Some(Outcome::Refused),
        }
    }

    /// Tabular text outside a table: a new table on its own block, in place
    /// of the selection, or at the caret as Insert Table puts one. None
    /// when the text is not a table, the caret is in code, HTML or math,
    /// or the selection starts or ends inside a table (a selection across
    /// cells shows it as raw text) that a new table would split.
    fn paste_as_table(&mut self, text: &str) -> Option<Outcome> {
        let grid = tabular::detect(text, Mode::Paste)?;
        let sel = self.sel();
        if self.splits_table(&sel) {
            return None;
        }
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
        let range = self.convert_range()?;
        let text = self.buffer.slice(range.clone())?;
        Some((range, tabular::detect(&text, Mode::Convert)?))
    }

    /// The text CSV/TSV to Table would read: the selection, or the
    /// paragraph at the caret. None in a table cell, for a selection
    /// that starts or ends inside a table it does not hold whole, and
    /// for text longer than `CONVERT_MAX`.
    fn convert_range(&mut self) -> Option<Range<usize>> {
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
        if range.len() > CONVERT_MAX || self.splits_table(&range) {
            return None;
        }
        Some(range)
    }

    /// Whether CSV/TSV to Table can run here, for the Ribbon. Cached for
    /// the text it would read (so moving the caret inside one paragraph
    /// reads it once) until that text changes; past `RIBBON_SCAN` bytes
    /// it is not read, and the answer is yes.
    pub(crate) fn can_convert_to_table(&mut self) -> bool {
        let Some(range) = self.convert_range() else {
            return false;
        };
        if range.len() > RIBBON_SCAN {
            return true;
        }
        let key = (range, self.buffer.revision());
        if let Some((k, ok)) = &self.format_cache.convertible {
            if *k == key {
                return *ok;
            }
        }
        let ok = self
            .buffer
            .slice(key.0.clone())
            .is_some_and(|t| tabular::detect(&t, Mode::Convert).is_some());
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

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use crate::structure::Outcome;
    use crate::Editor;
    use gpui_kit::{ClipboardItem, TestAppContext, VisualTestContext, WindowHandle};
    use markaround_text::Buffer;

    fn editor(cx: &mut TestAppContext, text: &str) -> WindowHandle<Editor> {
        let text = text.to_string();
        cx.add_window(move |_, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(text.as_bytes()).unwrap();
            e.live.reset();
            e
        })
    }

    fn after(e: &mut Editor, s: &str) {
        let at = e.buffer.text().find(s).unwrap() + s.len();
        e.move_to(at, false, false);
    }

    fn cell(e: &mut Editor) -> Option<(usize, usize)> {
        e.cell_cursor().map(|c| (c.row, c.col))
    }

    /// The grid table at the caret, as its cells' text.
    fn grid(e: &mut Editor) -> Vec<Vec<String>> {
        let g = e.grid_table_at(e.caret).expect("a grid table at the caret");
        let t = &g.model.table;
        (0..t.rows())
            .map(|r| (0..t.cols()).map(|c| t.cell(r, c).unwrap()).collect())
            .collect()
    }

    /// Excel's clipboard: CRLF after each row, a quoted cell with a line
    /// break and a pipe.
    const SHEET: &str = "Name\tQty\r\nPear\t\"3|4\r\nmore\"\r\n";

    #[gpui_kit::test]
    fn tabular_text_outside_a_table_becomes_one(cx: &mut TestAppContext) {
        for (doc, at, want) in [
            // On a blank line: the table takes its place.
            (
                "para\n\nend\n",
                "para\n",
                "para\n\n| Name | Qty          |\n| ---- | ------------ |\n\
                 | Pear | 3\\|4<br>more |\n\nend\n",
            ),
            // In a paragraph: after it, on its own block.
            (
                "one\ntwo\n\nend",
                "o",
                "one\ntwo\n\n| Name | Qty          |\n| ---- | ------------ |\n\
                 | Pear | 3\\|4<br>more |\n\nend",
            ),
            // CRLF: the Document's line endings, the rest byte for byte.
            (
                "para\r\n",
                "para\r\n",
                "para\r\n\r\n| Name | Qty          |\r\n| ---- | ------------ |\r\n\
                 | Pear | 3\\|4<br>more |\r\n",
            ),
        ] {
            let w = editor(cx, doc);
            w.update(cx, |e, _, _| {
                after(e, at);
                assert_eq!(e.paste_text(SHEET, false), Outcome::Done);
                assert_eq!(e.buffer.text(), want, "{doc:?}");
                // The caret is in the last cell of the new grid table.
                assert_eq!(cell(e), Some((1, 1)), "{doc:?}");
                e.undo();
                assert_eq!(e.buffer.text(), doc, "one undo step");
                assert!(!e.buffer.is_dirty());
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn a_selection_is_replaced_by_the_table(cx: &mut TestAppContext) {
        for (doc, sel, want) in [
            // Mid-line: the line is split around the table.
            (
                "keep this here\n",
                "this",
                "keep \n\n| a   | b   |\n| --- | --- |\n| 1   | 2   |\n\n here\n",
            ),
            // Whole lines, with their line break: kept apart by blank lines.
            (
                "top\nold\nbottom\n",
                "old\n",
                "top\n\n| a   | b   |\n| --- | --- |\n| 1   | 2   |\n\nbottom\n",
            ),
        ] {
            let w = editor(cx, doc);
            w.update(cx, |e, _, _| {
                let s = doc.find(sel).unwrap();
                e.move_to(s, false, false);
                e.move_to(s + sel.len(), true, false);
                assert_eq!(e.paste_text("a,b\n1,2\n", false), Outcome::Done);
                assert_eq!(e.buffer.text(), want, "{doc:?}");
                e.undo();
                assert_eq!(e.buffer.text(), doc, "one undo step");
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn other_text_pastes_as_it_is(cx: &mut TestAppContext) {
        for (doc, at, text) in [
            ("para\n", "par", "Hello, world.\nGoodbye, moon.\n"),
            ("para\n", "par", "a,b"),
            // In code, tabular text is still text.
            ("```\ncode\n```\n", "co", SHEET),
        ] {
            let w = editor(cx, doc);
            w.update(cx, |e, _, _| {
                after(e, at);
                let p = e.caret;
                assert_eq!(e.paste_text(text, false), Outcome::Done);
                let mut want = doc.to_string();
                want.insert_str(p, text);
                assert_eq!(e.buffer.text(), want);
            })
            .unwrap();
        }
        // Plain paste, and Source Mode: the text as it is.
        let w = editor(cx, "para\n");
        w.update(cx, |e, _, _| {
            after(e, "para");
            e.paste_text(SHEET, true);
            assert_eq!(e.buffer.text(), format!("para{SHEET}\n"));
            e.undo();
            e.toggle_view_mode();
            after(e, "para");
            e.paste_text(SHEET, false);
            assert_eq!(e.buffer.text(), format!("para{SHEET}\n"));
        })
        .unwrap();
    }

    const DOC: &str = "para\r\n\r\n| a | b | c |\r\n|---|---|:-:|\r\n| 1 | 2 | 3 |\r\n| 4 | 5 | 6 |\r\n\r\nend\r\n";

    #[gpui_kit::test]
    fn a_block_that_fits_fills_cells_as_cell_edits(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            after(e, "| 2");
            assert_eq!(e.paste_text("x\ty\r\nz|\tw\r\n", false), Outcome::Done);
            // Only the two rows' cells changed; padding and CRLF kept.
            assert_eq!(
                e.buffer.text(),
                "para\r\n\r\n| a | b | c |\r\n|---|---|:-:|\r\n| 1 | x | y |\r\n| 4 | z\\| | w |\r\n\r\nend\r\n"
            );
            assert_eq!(cell(e), Some((2, 2)), "the caret in the last filled cell");
            let s = e.cell_sel.clone().expect("the filled block is selected");
            assert_eq!((s.rows(), s.cols()), (1..3, 1..3));
            e.undo();
            assert_eq!(e.buffer.text(), DOC, "one undo step");
            // A column of lines fills down.
            after(e, "| a");
            e.paste_text("H\nR\n", false);
            assert_eq!(grid(e)[0][0], "H");
            assert_eq!(grid(e)[1][0], "R");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_block_that_does_not_fit_grows_the_table(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            after(e, "| 5");
            assert_eq!(e.paste_text("p\tq\tr\ns\tt\tu\n", false), Outcome::Done);
            assert_eq!(
                grid(e),
                [
                    ["a", "b", "c", ""],
                    ["1", "2", "3", ""],
                    ["4", "p", "q", "r"],
                    ["", "s", "t", "u"],
                ]
            );
            let text = e.buffer.text();
            // One Structural Table Edit: padded, CRLF, alignment kept.
            assert!(text.contains("| --- | --- | :-: | --- |\r\n"), "{text:?}");
            assert!(text.starts_with("para\r\n\r\n| a "));
            assert!(text.ends_with("|\r\n\r\nend\r\n"));
            assert_eq!(cell(e), Some((3, 3)));
            e.undo();
            assert_eq!(e.buffer.text(), DOC, "one undo step");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_cell_selection_fills_from_its_top_left(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            after(e, "| 6");
            assert!(e.extend_cells("up"));
            assert!(e.extend_cells("left"));
            e.paste_text("A\tB\nC\tD", false);
            assert_eq!(grid(e)[1], ["1", "A", "B"]);
            assert_eq!(grid(e)[2], ["4", "C", "D"]);
            e.undo();
            assert_eq!(e.buffer.text(), DOC);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn one_cell_of_text_is_a_cell_edit_at_the_caret(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            after(e, "| 2");
            e.paste_text("a, b", false);
            assert_eq!(grid(e)[1][1], "2a, b");
            e.undo();
            // A spreadsheet's single cell ends in a line break.
            after(e, "| 2");
            e.paste_text("z\r\n", false);
            assert_eq!(grid(e)[1][1], "2z");
            e.undo();
            // Plain paste in a cell: a line break is `<br>`, as typed.
            after(e, "| 2");
            e.paste_text("x\ty\nz", true);
            assert_eq!(grid(e)[1][1], "2x\ty<br>z");
            assert_eq!(grid(e).len(), 3);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn one_cell_of_text_over_selected_cells_fills_the_top_left(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            after(e, "| 6");
            assert!(e.extend_cells("up"));
            assert!(e.extend_cells("left"));
            assert_eq!(e.paste_text("Z", false), Outcome::Done);
            assert_eq!(grid(e)[1], ["1", "Z", "3"]);
            assert_eq!(grid(e)[2], ["4", "5", "6"]);
            e.undo();
            assert_eq!(e.buffer.text(), DOC);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_selection_across_cells_never_splits_the_table(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            // From inside cell "2" to inside cell "5": the table shows as
            // raw text, and the paste is text in it, not a new table.
            let (s, t) = (DOC.find("2 |").unwrap(), DOC.find("5 |").unwrap());
            e.move_to(s, false, false);
            e.move_to(t, true, false);
            assert!(e.grid_table_at(s).is_none(), "raw while selected");
            assert!(!e.can_convert_to_table());
            assert!(!e.csv_to_table());
            assert_eq!(e.paste_text("x\ty\n1\t2\n", false), Outcome::Done);
            let mut want = DOC.to_string();
            want.replace_range(s..t, "x\ty\n1\t2\n");
            assert_eq!(e.buffer.text(), want);
            e.undo();
            assert_eq!(e.buffer.text(), DOC);
            // A selection holding the whole table may become one.
            let (s, t) = (DOC.find("| a").unwrap(), DOC.find("\r\n\r\nend").unwrap());
            // (Set directly: a caret moved to a grid table's first byte
            // goes into its first cell.)
            (e.anchor, e.caret) = (s, t);
            assert_eq!(e.paste_text("x\ty\n", false), Outcome::Done);
            assert!(
                e.buffer.text().contains("| x   | y   |"),
                "{:?}",
                e.buffer.text()
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn the_line_after_a_code_block_at_the_end_is_outside_it(cx: &mut TestAppContext) {
        for doc in ["```\ncode\n```\n", "$$\nx\n$$\n", "<div>\nhi\n</div>\n"] {
            let w = editor(cx, doc);
            w.update(cx, |e, _, _| {
                e.move_to(doc.len(), false, false);
                assert_eq!(e.paste_text("a\tb\n", false), Outcome::Done);
                assert_eq!(
                    e.buffer.text(),
                    format!("{doc}\n| a   | b   |\n| --- | --- |\n"),
                    "{doc:?}"
                );
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn typing_after_a_paste_is_its_own_undo_step(cx: &mut TestAppContext) {
        // As text, and as one cell's text in a table.
        for (doc, at, text, want) in [
            ("para\n", "para", "Hello, world.", "paraHello, world.\n"),
            (DOC, "| 2", "z\r\n", &DOC.replace("| 2 |", "| 2z |")),
        ] {
            let w = editor(cx, doc);
            w.update(cx, |e, _, _| {
                after(e, at);
                assert_eq!(e.paste_text(text, false), Outcome::Done);
                e.insert("q", false);
                e.undo();
                assert_eq!(e.buffer.text(), want, "{doc:?}");
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn growing_over_overflow_cells_asks_first(cx: &mut TestAppContext) {
        let doc = "| a | b |\n|---|---|\n| 1 | 2 | 3 |\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            after(e, "| 2");
            assert_eq!(e.paste_text("x\ty\n", false), Outcome::Confirm(1));
            assert_eq!(
                e.buffer.text(),
                doc,
                "nothing changes before the user agrees"
            );
            assert!(e.confirm_structural());
            assert_eq!(grid(e)[1], ["1", "x", "y"]);
            e.undo();
            assert_eq!(e.buffer.text(), doc);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn csv_to_table_converts_the_paragraph_or_selection(cx: &mut TestAppContext) {
        let doc = "intro\r\n\r\nname, qty\r\npear, 3\r\n\r\nend\r\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            after(e, "intro");
            assert!(!e.can_convert_to_table(), "prose");
            assert!(!e.csv_to_table());
            after(e, "pe");
            assert!(e.can_convert_to_table());
            assert!(e.csv_to_table());
            assert_eq!(
                e.buffer.text(),
                "intro\r\n\r\n| name | qty |\r\n| ---- | --- |\r\n| pear | 3   |\r\n\r\nend\r\n"
            );
            assert_eq!(cell(e), Some((0, 0)));
            // In the table there is nothing to convert.
            assert!(!e.can_convert_to_table());
            e.undo();
            assert_eq!(e.buffer.text(), doc, "one undo step");
            // A selection within a paragraph: just that text.
            let doc = "see x\ty here\n";
            e.buffer = Buffer::open(doc.as_bytes()).unwrap();
            e.live.reset();
            e.move_to(4, false, false);
            e.move_to(7, true, false);
            assert!(e.csv_to_table());
            assert_eq!(
                e.buffer.text(),
                "see \n\n| x   | y   |\n| --- | --- |\n\n here\n"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn ctrl_v_pastes_smart_and_ctrl_shift_v_plain(cx: &mut TestAppContext) {
        cx.update(crate::bind_editor_keys);
        let w = editor(cx, "para\n\n");
        let cx = &mut VisualTestContext::from_window(w.into(), cx);
        w.update(cx, |e, window, cx| {
            e.move_to(e.buffer.len_bytes(), false, false);
            window.focus(&e.focus, cx);
            cx.write_to_clipboard(ClipboardItem::new_string("a\tb\n".into()));
        })
        .unwrap();
        let m = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        cx.simulate_keystrokes(&format!("{m}-v"));
        let text = w.update(cx, |e, _, _| e.buffer.text()).unwrap();
        assert_eq!(text, "para\n\n| a   | b   |\n| --- | --- |\n");
        w.update(cx, |e, _, _| {
            e.undo();
            e.move_to(e.buffer.len_bytes(), false, false);
        })
        .unwrap();
        cx.simulate_keystrokes(&format!("{m}-shift-v"));
        let text = w.update(cx, |e, _, _| e.buffer.text()).unwrap();
        assert_eq!(text, "para\n\na\tb\n");
    }

    #[gpui_kit::test]
    fn the_ribbon_knows_when_text_converts(cx: &mut TestAppContext) {
        use gpui_kit::AppContext as _;
        let doc = "prose here\n\na\tb\n";
        let w = editor(cx, doc);
        let ribbon = cx.new(|_| crate::ribbon::Ribbon::new());
        let e = w.root(cx).unwrap();
        let sync = |cx: &mut TestAppContext, p: usize| {
            w.update(cx, |e, _, _| e.move_to(p, false, false)).unwrap();
            ribbon.update(cx, |r, cx| r.refresh(Some(&e), cx));
            ribbon.read_with(cx, |r, _| r.convertible())
        };
        // Not read while the Insert tab is hidden; read on showing it.
        assert!(!sync(cx, doc.find('b').unwrap()));
        assert!(w
            .update(cx, |e, _, _| e.format_cache.convertible.is_none())
            .unwrap());
        ribbon.update(cx, |r, cx| r.show_tab(crate::ribbon::RibbonTab::Insert, cx));
        assert!(ribbon.read_with(cx, |r, _| r.convertible()));
        assert!(!sync(cx, 2));
        assert!(sync(cx, doc.find('b').unwrap()));
        // Moving inside the paragraph reads it once: the cache is keyed
        // by the text it reads, not the caret.
        let key = |cx: &mut TestAppContext| {
            w.update(cx, |e, _, _| e.format_cache.convertible.clone())
                .unwrap()
        };
        let before = key(cx);
        assert!(sync(cx, doc.find('a').unwrap()));
        assert_eq!(key(cx), before);
        // The Action converts it, as one undo step.
        let cx = &mut VisualTestContext::from_window(w.into(), cx);
        w.update(cx, |e, window, cx| window.focus(&e.focus, cx))
            .unwrap();
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::ribbon::CsvToTable), cx);
        });
        w.update(cx, |e, _, _| {
            assert_eq!(
                e.buffer.text(),
                "prose here\n\n| a   | b   |\n| --- | --- |\n"
            );
            e.undo();
            assert_eq!(e.buffer.text(), doc);
        })
        .unwrap();
    }
}
