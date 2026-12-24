//! Structural Table Edits in Live Preview (PRD 4.4): the Table Tools
//! commands, row and column grips with drag to reorder, the `+` buttons,
//! rectangular multi-cell selection, and inserting a new table.
//!
//! A Structural Table Edit rewrites the whole table through
//! `markaround-table` (padded and rectangular, ADR-0002) as one text patch,
//! so it is one undo step. One that would drop Overflow Cells is held until
//! the user confirms in a gpui-kit dialog; nothing is dropped before that.
//! Clearing a block of selected cells is not structural: it is Cell Edits on
//! the rows it touches (`Table::clear_cells`), also one undo step.

use crate::live::GridTable;
use crate::Editor;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use markaround_table::{Align, EditError, Structural, Table};
use std::ops::Range;

/// A rectangular block of cells in one grid table, from the cell where it
/// started (`anchor`) to the one it reaches (`head`), as (row, column).
/// Dropped on every edit and caret move; the table is named by its first
/// byte and first line when the selection was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CellSel {
    pub span_start: usize,
    pub lines_start: usize,
    pub anchor: (usize, usize),
    pub head: (usize, usize),
}

impl CellSel {
    pub(crate) fn rows(&self) -> Range<usize> {
        self.anchor.0.min(self.head.0)..self.anchor.0.max(self.head.0) + 1
    }

    pub(crate) fn cols(&self) -> Range<usize> {
        self.anchor.1.min(self.head.1)..self.anchor.1.max(self.head.1) + 1
    }
}

/// A table command, from the Ribbon, a shortcut, a grip or a `+` button.
impl PendingStructural {
    /// Still waiting on the text of `revision`, the one it was planned on.
    pub(crate) fn current_at(&self, revision: u64) -> bool {
        self.revision == revision
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TableCommand {
    InsertRowAbove,
    InsertRowBelow,
    InsertColumnLeft,
    InsertColumnRight,
    DeleteRows,
    DeleteColumns,
    DeleteTable,
    Align(Align),
    Sort { descending: bool },
    AppendRow,
    AppendColumn,
    MoveRow { from: usize, to: usize },
    MoveColumn { from: usize, to: usize },
}

/// A Structural Table Edit waiting for the user to confirm that it drops
/// Overflow Cells. It applies only to the text it was planned on.
pub(crate) struct PendingStructural {
    span: Range<usize>,
    revision: u64,
    edit: Structural,
    place: (usize, usize),
    select: Option<(Range<usize>, Range<usize>)>,
    /// The text of the Overflow Cells it drops, for the dialog.
    dropped: Vec<String>,
}

/// The dialog's question about dropping the Overflow Cells `dropped`: its
/// title, and what it says. It quotes their text, which nothing else in
/// Live Preview shows.
fn drop_question(dropped: &[String]) -> (String, String) {
    /// How many cells are quoted, and how much of each, in characters.
    const CELLS: usize = 5;
    const CHARS: usize = 60;
    let n = dropped.len();
    let title = if n == 1 {
        "Drop 1 Overflow Cell?".to_string()
    } else {
        format!("Drop {n} Overflow Cells?")
    };
    let texts: Vec<&String> = dropped.iter().filter(|t| !t.is_empty()).collect();
    let mut quoted: Vec<String> = texts
        .iter()
        .take(CELLS)
        .map(|t| {
            let cut: String = t.chars().take(CHARS).collect();
            let more = if cut.len() < t.len() { "…" } else { "" };
            format!("“{cut}{more}”")
        })
        .collect();
    if texts.len() > CELLS {
        quoted.push(format!("and {} more", texts.len() - CELLS));
    }
    let lost = if quoted.is_empty() {
        "They are empty.".to_string()
    } else {
        format!("This text will be lost: {}.", quoted.join(", "))
    };
    (
        title,
        format!(
            "This change rewrites the table without the cells past its last \
             column, which GitHub does not show. {lost}"
        ),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Done,
    /// Nothing to do: no table at the caret, read-only, out of range, or
    /// an edit that would change nothing.
    Refused,
    /// Held: it would drop this many Overflow Cells (`confirm_structural`).
    Confirm(usize),
}

/// The table at the caret, for the Table Tools tab: its shape, and what the
/// commands may do there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TableState {
    pub rows: usize,
    pub cols: usize,
    /// Body rows are selected (the header cannot be deleted).
    pub can_delete_rows: bool,
    /// Not every column is selected (a table keeps one).
    pub can_delete_cols: bool,
    /// The selected columns' alignment, when they share one.
    pub align: Option<Align>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Axis {
    Row,
    Col,
}

/// A mouse drag that may select cells: where it started, in the grid
/// table named by its first line and first byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DragCell {
    pub lines_start: usize,
    pub span_start: usize,
    /// The (row, column) pressed in: the cell selection's anchor.
    pub cell: (usize, usize),
    /// The caret the press placed, where a text selection starts again
    /// when the drag comes back into that cell.
    pub offset: usize,
}

/// A row or column grip being dragged: `from` moves to `to` on release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GripDrag {
    pub lines_start: usize,
    pub axis: Axis,
    pub from: usize,
    pub to: usize,
}

/// What a table command acts on: the grid table, the block of cells (rows,
/// columns), and the cell the caret is in.
pub(crate) type Target = (GridTable, Range<usize>, Range<usize>, (usize, usize));

/// A table's line breaks: its own first one, else the Document's.
fn eol_of(text: &str, doc: &'static str) -> &'static str {
    match text.find('\n') {
        Some(i) if i > 0 && text.as_bytes()[i - 1] == b'\r' => "\r\n",
        Some(_) => "\n",
        None => doc,
    }
}

impl Editor {
    /// The cell selection, while it still fits the grid table it names.
    pub(crate) fn cell_selection(&mut self) -> Option<(GridTable, CellSel)> {
        let s = self.view.cell_sel.clone()?;
        let g = self
            .grid_table_at(s.span_start)
            .filter(|g| g.span.start == s.span_start && g.lines.start == s.lines_start)?;
        let t = &g.model.table;
        (s.rows().end <= t.rows() && s.cols().end <= t.cols()).then_some((g, s))
    }

    /// What a table command acts on: the grid table, and the block of cells
    /// (the cell selection, or the caret's cell), with the cell to keep the
    /// caret in.
    pub(crate) fn table_target(&mut self) -> Option<Target> {
        if let Some((g, s)) = self.cell_selection() {
            return Some((g, s.rows(), s.cols(), s.head));
        }
        let cur = self.cell_cursor()?;
        let at = (cur.row, cur.col);
        Some((
            GridTable {
                span: cur.span,
                lines: cur.lines,
                model: cur.model,
            },
            at.0..at.0 + 1,
            at.1..at.1 + 1,
            at,
        ))
    }

    /// The Table Tools tab's state; None when the caret is not in a grid
    /// table.
    pub(crate) fn table_state(&mut self) -> Option<TableState> {
        let (g, rows, cols, _) = self.table_target()?;
        let t = &g.model.table;
        let first = t.aligns.get(cols.start).copied();
        let same = t.aligns[cols.clone()].iter().all(|a| Some(*a) == first);
        Some(TableState {
            rows: t.rows(),
            cols: t.cols(),
            can_delete_rows: rows.end > 1,
            can_delete_cols: cols.len() < t.cols(),
            align: first.filter(|_| same),
        })
    }

    /// Run a table command. A Structural Table Edit that would drop
    /// Overflow Cells is held and reported, not applied.
    pub(crate) fn table_command(&mut self, cmd: TableCommand) -> Outcome {
        if self.locked() {
            return Outcome::Refused;
        }
        self.end_composition();
        let Some((g, rows, cols, at)) = self.table_target() else {
            return Outcome::Refused;
        };
        let t = &g.model.table;
        let (nr, nc) = (t.rows(), t.cols());
        let all_cols = 0..nc;
        use Structural as S;
        use TableCommand as C;
        let (edit, place, select) = match cmd {
            C::DeleteTable => return self.delete_table(&g),
            C::AppendRow => return self.append_row(&g, at.1),
            C::InsertRowAbove => {
                // Nothing goes above the header: a row goes under it.
                let r = rows.start.max(1);
                (S::InsertRow(r), (r, at.1), None)
            }
            C::InsertRowBelow => (S::InsertRow(rows.end), (rows.end, at.1), None),
            C::InsertColumnLeft => (S::InsertCol(cols.start), (at.0, cols.start), None),
            C::InsertColumnRight => (S::InsertCol(cols.end), (at.0, cols.end), None),
            C::AppendColumn => (S::InsertCol(nc), (0, nc), None),
            C::DeleteRows => {
                let r = rows.start.max(1)..rows.end;
                if r.is_empty() {
                    return Outcome::Refused;
                }
                let left = nr - r.len();
                (
                    S::DeleteRows(r.clone()),
                    (r.start.min(left - 1), at.1),
                    None,
                )
            }
            C::DeleteColumns => {
                if cols.len() >= nc {
                    return Outcome::Refused;
                }
                let left = nc - cols.len();
                (
                    S::DeleteCols(cols.clone()),
                    (at.0, cols.start.min(left - 1)),
                    None,
                )
            }
            C::Align(align) => (
                S::Align {
                    cols: cols.clone(),
                    align,
                },
                at,
                (rows.len() > 1 || cols.len() > 1).then(|| (rows.clone(), cols.clone())),
            ),
            C::Sort { descending } => (
                S::Sort {
                    col: at.1,
                    descending,
                },
                (0, at.1),
                None,
            ),
            C::MoveRow { from, to } => (
                S::MoveRow { from, to },
                (to, 0),
                Some((to..to + 1, all_cols)),
            ),
            C::MoveColumn { from, to } => {
                (S::MoveCol { from, to }, (0, to), Some((0..nr, to..to + 1)))
            }
        };
        self.apply_structural(g.span, edit, place, select, false)
    }

    /// Rewrite the table at `span` by `edit`, put the caret in cell `place`
    /// of the result and select `select` there. One undo step.
    pub(crate) fn apply_structural(
        &mut self,
        span: Range<usize>,
        edit: Structural,
        place: (usize, usize),
        select: Option<(Range<usize>, Range<usize>)>,
        drop_overflow: bool,
    ) -> Outcome {
        let Some(text) = self.buffer.slice(span.clone()) else {
            return Outcome::Refused;
        };
        let Some(t) = Table::parse(&text) else {
            return Outcome::Refused;
        };
        let eol = eol_of(&text, self.buffer.line_ending().as_str());
        let new = match t.structural_edit(&edit, eol, drop_overflow) {
            Ok(new) => new,
            Err(EditError::DropsOverflow(n)) => {
                let dropped = t.overflow_dropped_by(&edit);
                let dropped = dropped.into_iter().map(str::to_owned).collect();
                self.view.pending_table = Some(PendingStructural {
                    span,
                    revision: self.buffer.revision(),
                    edit,
                    place,
                    select,
                    dropped,
                });
                return Outcome::Confirm(n);
            }
            Err(EditError::OutOfRange | EditError::NoChange) => return Outcome::Refused,
        };
        if new != text {
            if self.replace_raw(span.clone(), &new, true).is_none() {
                return Outcome::Refused;
            }
            // Typing after it is a new undo step.
            self.buffer.commit_group();
        }
        self.place_in_cell(span.start, place);
        if let Some((rows, cols)) = select {
            self.select_cells(span.start, rows, cols);
        }
        Outcome::Done
    }

    /// Apply the held Structural Table Edit, dropping its Overflow Cells:
    /// the user confirmed. Refused if the text changed since it was planned.
    pub(crate) fn confirm_structural(&mut self) -> bool {
        let Some(p) = self.view.pending_table.take() else {
            return false;
        };
        if p.revision != self.buffer.revision() {
            self.status.set(crate::notice::Notice::error(
                "The table changed; the edit was not made.",
            ));
            return false;
        }
        self.apply_structural(p.span, p.edit, p.place, p.select, true) == Outcome::Done
    }

    pub(crate) fn cancel_structural(&mut self) {
        self.view.pending_table = None;
    }

    /// Run a table command, asking first (a gpui-kit dialog) when it would
    /// drop Overflow Cells.
    pub(crate) fn run_table_command(
        &mut self,
        cmd: TableCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Outcome::Confirm(n) = self.table_command(cmd) {
            self.ask_drop_overflow(n, window, cx);
        }
    }

    /// The held edit, while the text is still what it was planned on.
    fn pending_current(&self) -> Option<&PendingStructural> {
        self.view
            .pending_table
            .as_ref()
            .filter(|p| p.revision == self.buffer.revision())
    }

    pub(crate) fn ask_drop_overflow(
        &mut self,
        n: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The dialog layer lives in gpui-kit's Root, which every app window
        // has; without it, say why nothing happened.
        if window.root::<gpui_kit::base::Root>().flatten().is_none() {
            self.view.pending_table = None;
            self.status.set(crate::notice::Notice::error(format!(
                "Not changed: the edit would drop {n} Overflow Cell{}.",
                if n == 1 { "" } else { "s" }
            )));
            return;
        }
        // Opened once the event that asked is done: a click on a `+`
        // button would otherwise focus the Editor again, under the dialog.
        // The view that asked holds the edit, and may not be the resident
        // one by then (a drop in a parked view's grip): it is made
        // resident, as the view the user is working in.
        let view = self.view_id();
        cx.defer_in(window, move |e, window, cx| {
            if e.make_resident(view) {
                e.open_drop_dialog(window, cx);
            }
        });
    }

    /// Ask about the held edit, unless the text changed since it was
    /// planned (an edit or reload in between) or a dialog is already open:
    /// a second command before the first dialog opened asks only once, for
    /// the edit now held. The answer acts on the view that asked.
    fn open_drop_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.view_id();
        let Some((title, says)) = self.pending_current().map(|p| drop_question(&p.dropped)) else {
            self.view.pending_table = None;
            return;
        };
        if window.has_active_dialog(cx) {
            return;
        }
        let me = cx.entity().downgrade();
        // The view that asked takes the answer, and the keyboard back.
        let answer = move |drop: bool, window: &mut Window, cx: &mut App| {
            let focus = me.update(cx, |e, cx| {
                e.make_resident(view).then(|| {
                    if drop {
                        e.confirm_structural();
                    } else {
                        e.cancel_structural();
                    }
                    cx.notify();
                    e.view.focus.clone()
                })
            });
            if let Ok(Some(focus)) = focus {
                window.focus(&focus, cx);
            }
        };
        window.open_alert_dialog(cx, move |alert, _, _| {
            let press = |drop: bool| {
                let answer = answer.clone();
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    window.close_dialog(cx);
                    answer(drop, window, cx);
                }
            };
            let (enter, escape) = (answer.clone(), answer.clone());
            alert
                .title(title.clone())
                .description(says.clone())
                // The dialog opens on Cancel. Only the Drop button drops:
                // Enter anywhere else is the dialog's own Confirm, which
                // cancels too, as the cells it would lose do not show.
                .footer(
                    DialogFooter::new()
                        .child(Button::new("cancel").label("Cancel").on_click(press(false)))
                        .child(
                            crate::dialog_keys::buttons().child(
                                Button::new("drop")
                                    .label("Drop and Change")
                                    .primary()
                                    .on_click(press(true)),
                            ),
                        ),
                )
                .on_ok(move |_, window, cx| {
                    enter(false, window, cx);
                    true
                })
                .on_cancel(move |_, window, cx| {
                    escape(false, window, cx);
                    true
                })
        });
    }

    /// Put the caret at the end of cell (row, column) of the grid table
    /// starting at `span_start`, clamped to the table.
    pub(crate) fn place_in_cell(&mut self, span_start: usize, (row, col): (usize, usize)) {
        let Some(g) = self.grid_table_at(span_start) else {
            return;
        };
        let t = &g.model.table;
        let (row, col) = (row.min(t.rows() - 1), col.min(t.cols() - 1));
        match t.cell_range(row, col) {
            Some(r) => self.move_to(span_start + r.end, false, false),
            None => {
                let end = span_start + t.row_line(row).map_or(0, |l| l.end);
                self.move_to(end, false, false);
                self.view.cell_hint = Some((self.view.caret, col));
            }
        }
    }

    /// Select a block of cells of the grid table starting at `span_start`.
    pub(crate) fn select_cells(
        &mut self,
        span_start: usize,
        rows: Range<usize>,
        cols: Range<usize>,
    ) {
        let Some(g) = self.grid_table_at(span_start) else {
            return;
        };
        self.view.anchor = self.view.caret;
        self.view.cell_sel = Some(CellSel {
            span_start,
            lines_start: g.lines.start,
            anchor: (rows.start, cols.start),
            head: (rows.end - 1, cols.end - 1),
        });
    }

    /// Delete or Backspace with cells selected: clear their text, as Cell
    /// Edits on their rows, in one undo step. False when no cells are
    /// selected.
    pub(crate) fn clear_cell_selection(&mut self) -> bool {
        let Some((g, s)) = self.cell_selection() else {
            return false;
        };
        let Ok(patches) = g.model.table.clear_cells(s.rows(), s.cols()) else {
            return true;
        };
        let base = g.span.start;
        if !self.apply_row_patches(base, &patches) {
            return true; // nothing to clear
        }
        self.place_in_cell(base, s.head);
        self.view.cell_sel = Some(CellSel {
            lines_start: g.lines.start,
            ..s
        });
        true
    }

    /// Apply Cell Edits to rows of the table starting at `base`: each
    /// patch is a row's line (in the table text, without its line break)
    /// and its new text, in row order. One replacement from the first row
    /// to the last, the bytes between them as they are: one undo step.
    /// False when nothing changed.
    pub(crate) fn apply_row_patches(
        &mut self,
        base: usize,
        patches: &[(Range<usize>, String)],
    ) -> bool {
        let (Some(first), Some(last)) = (patches.first(), patches.last()) else {
            return false;
        };
        let range = base + first.0.start..base + last.0.end;
        let Some(old) = self.buffer.slice(range.clone()) else {
            return false;
        };
        // The rows' new text, with the bytes between them as they are.
        let mut new = String::new();
        let mut at = first.0.start;
        for (line, text) in patches {
            new.push_str(
                old.get(at - first.0.start..line.start - first.0.start)
                    .unwrap_or(""),
            );
            new.push_str(text);
            at = line.end;
        }
        if new == old || self.replace_raw(range, &new, true).is_none() {
            return false;
        }
        self.buffer.commit_group();
        true
    }

    /// Shift+arrow with the caret in a grid cell: grow or shrink the cell
    /// selection by a cell. Within a cell's text, Shift+Left and
    /// Shift+Right select text as usual (false: not handled here).
    pub(crate) fn extend_cells(&mut self, key: &str) -> bool {
        let Some(cur) = self.cell_cursor() else {
            return false;
        };
        let t = &cur.model.table;
        let sel = self.cell_selection().map(|(_, s)| s);
        let from = sel.as_ref().map_or((cur.row, cur.col), |s| s.head);
        if sel.is_none() {
            let text = cur.model.table.cell_range(cur.row, cur.col);
            let text = text.map(|r| cur.span.start + r.start..cur.span.start + r.end);
            let inside = match (key, &text) {
                ("left", Some(r)) => self.view.caret > r.start,
                ("right", Some(r)) => self.view.caret < r.end,
                _ => false,
            };
            if inside {
                return false;
            }
        }
        let to = match key {
            "left" => (from.0, from.1.saturating_sub(1)),
            "right" => (from.0, (from.1 + 1).min(t.cols() - 1)),
            "up" => (from.0.saturating_sub(1), from.1),
            "down" => ((from.0 + 1).min(t.rows() - 1), from.1),
            _ => return false,
        };
        if to == from {
            // At the table's edge: nothing to grow into. Keep the cells or
            // the text selected as they are.
            return true;
        }
        let anchor = sel.as_ref().map_or((cur.row, cur.col), |s| s.anchor);
        let span_start = cur.span.start;
        let lines_start = cur.lines.start;
        self.place_in_cell(span_start, to);
        self.view.cell_sel = (anchor != to).then_some(CellSel {
            span_start,
            lines_start,
            anchor,
            head: to,
        });
        true
    }

    /// Delete the whole table, and a blank line it leaves doubled. One
    /// undo step; the table's Overflow Cells go with it, by the user's
    /// choice.
    fn delete_table(&mut self, g: &GridTable) -> Outcome {
        let n = self.buffer.len_lines();
        let blank = |e: &Self, l: usize| e.buffer.line_text(l).trim().is_empty();
        let range = if g.lines.end < n {
            let mut end = g.lines.end;
            let before_blank = g.lines.start == 0 || blank(self, g.lines.start - 1);
            if end + 1 < n && blank(self, end) && before_blank {
                end += 1;
            }
            self.buffer.line_start(g.lines.start)..self.buffer.line_start(end)
        } else if g.lines.start > 0 {
            // The last block: take the line break before it instead.
            self.buffer.line_end(g.lines.start - 1)..g.span.end
        } else {
            g.span.clone()
        };
        if self.replace_raw(range, "", true).is_none() {
            return Outcome::Refused;
        }
        self.buffer.commit_group();
        // The caret may now be on the pipe of a table that followed.
        self.settle_in_cell();
        Outcome::Done
    }

    /// Append an empty row in the last row's style (as Tab in the last
    /// cell does): one insertion, not a rewrite. The caret goes into it.
    fn append_row(&mut self, g: &GridTable, col: usize) -> Outcome {
        let Some(text) = self.buffer.slice(g.span.clone()) else {
            return Outcome::Refused;
        };
        let eol = eol_of(&text, self.buffer.line_ending().as_str());
        let (at, row) = g.model.table.append_row(eol);
        let at = g.span.start + at;
        if self.replace_raw(at..at, &row, true).is_none() {
            return Outcome::Refused;
        }
        self.buffer.commit_group();
        let rows = g.model.table.rows();
        self.place_in_cell(g.span.start, (rows, col));
        Outcome::Done
    }

    /// Insert a new table of `rows` rows (the header included) and `cols`
    /// columns at the caret, on its own block: in place of a blank line,
    /// or after the block holding the caret. Its header cells are named,
    /// and the first one is selected for typing over. One undo step.
    pub(crate) fn insert_table(&mut self, rows: usize, cols: usize) -> bool {
        if self.locked() || rows == 0 || cols == 0 {
            return false;
        }
        self.end_composition();
        let eol = self.buffer.line_ending().as_str();
        let mut cells = vec![(1..=cols).map(|c| format!("Column {c}")).collect()];
        cells.resize(rows, vec![String::new(); cols]);
        let Some(table) = Table::from_cells(&cells, eol) else {
            return false;
        };
        let Some(start) = self.insert_block(&table, true) else {
            return false;
        };
        self.buffer.commit_group();
        // Select the first header cell's text.
        if let Some(g) = self.grid_table_at(start) {
            if let Some(r) = g.model.table.cell_range(0, 0) {
                self.move_to(start + r.start, false, false);
                self.move_to(start + r.end, true, false);
            }
        }
        true
    }

    /// Insert `block` (a table, or another block's text, without a final
    /// line break) at the caret on its own block: in place of a blank
    /// line, or after the block holding the caret, with the blank lines it
    /// needs around it in the Document's line endings. Returns where the
    /// block starts. The undo group is left open for the caller to close.
    pub(crate) fn insert_block(&mut self, block: &str, boundary: bool) -> Option<usize> {
        let eol = self.buffer.line_ending().as_str();
        let n = self.buffer.len_lines();
        let blank = |e: &Self, l: usize| e.buffer.line_text(l).trim().is_empty();
        let line = self.buffer.line_of(self.view.caret);
        // (what to replace, the blank lines it needs before, and after).
        let (range, before, after) = if blank(self, line) {
            let r = self.buffer.line_start(line)..self.buffer.line_end(line);
            let before = usize::from(line > 0 && !blank(self, line - 1));
            // Before a paragraph, or as the Document's last line after a
            // final line break, which the file keeps.
            let after = (line + 1 < n && !blank(self, line + 1)) || (line + 1 == n && line > 0);
            (r, before, after)
        } else {
            let end = self
                .block_around(self.view.caret)
                .map_or(self.view.caret, |(r, _)| r.end.max(self.view.caret));
            let last = self
                .buffer
                .line_of(end.saturating_sub(1).max(self.buffer.line_start(line)));
            let at = self.buffer.line_end(last);
            let after = last + 1 < n && !blank(self, last + 1);
            (at..at, 2, after)
        };
        let lead = eol.repeat(before);
        let text = format!("{lead}{block}{}", if after { eol } else { "" });
        let start = range.start + lead.len();
        self.replace_raw(range, &text, boundary)?;
        Some(start)
    }
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::{Outcome, TableCommand as C};
    use crate::test_support::editor;
    use crate::Editor;
    use gpui_kit::TestAppContext;
    use markaround_table::Align;
    use markaround_text::Buffer;

    fn after(e: &mut Editor, s: &str) {
        let at = e.buffer.text().find(s).unwrap() + s.len();
        e.move_to(at, false, false);
    }

    fn cell(e: &mut Editor) -> Option<(usize, usize)> {
        e.cell_cursor().map(|c| (c.row, c.col))
    }

    const DOC: &str = "para\r\n\r\n| a | b |\r\n|---|:-:|\r\n| 1 | 2 |\r\n| 3 | 4 |\r\n\r\nend\r\n";

    /// The table's rows, as their cells' text.
    fn grid(e: &mut Editor) -> Vec<Vec<String>> {
        let g = e
            .grid_table_at(e.view.caret)
            .expect("a grid table at the caret");
        let t = &g.model.table;
        (0..t.rows())
            .map(|r| (0..t.cols()).map(|c| t.cell(r, c).unwrap()).collect())
            .collect()
    }

    #[gpui_kit::test]
    fn each_structural_edit_is_one_undo_step_and_keeps_the_rest(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            for cmd in [
                C::InsertRowAbove,
                C::InsertRowBelow,
                C::InsertColumnLeft,
                C::InsertColumnRight,
                C::DeleteRows,
                C::DeleteColumns,
                C::Align(Align::Right),
                C::Sort { descending: true },
                C::AppendRow,
                C::AppendColumn,
                C::MoveRow { from: 1, to: 2 },
                C::MoveColumn { from: 0, to: 1 },
                C::DeleteTable,
            ] {
                after(e, "| 1");
                assert_eq!(e.table_command(cmd), Outcome::Done, "{cmd:?}");
                let text = e.buffer.text();
                assert_ne!(text, DOC, "{cmd:?}");
                // CRLF throughout, and the text around the table untouched.
                assert!(!text.replace("\r\n", "").contains('\n'), "{cmd:?}");
                assert!(text.starts_with("para\r\n\r\n"), "{cmd:?}");
                assert!(text.ends_with("\r\nend\r\n"), "{cmd:?} {text:?}");
                if cmd != C::DeleteTable {
                    assert!(text.ends_with("|\r\n\r\nend\r\n"), "{cmd:?}");
                    assert!(cell(e).is_some(), "{cmd:?}: the caret stays in the table");
                }
                e.undo();
                assert_eq!(e.buffer.text(), DOC, "{cmd:?}: one undo step");
                assert!(!e.buffer.is_dirty());
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn commands_shape_the_table(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            after(e, "| 3");
            e.table_command(C::InsertRowAbove);
            assert_eq!(cell(e), Some((2, 0)));
            assert_eq!(grid(e)[2], ["", ""]);
            assert_eq!(grid(e)[3], ["3", "4"]);
            e.table_command(C::InsertColumnRight);
            assert_eq!(cell(e), Some((2, 1)));
            assert_eq!(grid(e)[0], ["a", "", "b"]);
            e.table_command(C::DeleteColumns);
            e.table_command(C::DeleteRows);
            assert_eq!(grid(e), [["a", "b"], ["1", "2"], ["3", "4"]]);
            // The padded form, with the alignment kept.
            assert_eq!(
                e.buffer.text(),
                "para\r\n\r\n| a   |  b  |\r\n| --- | :-: |\r\n| 1   |  2  |\r\n| 3   |  4  |\r\n\r\nend\r\n"
            );
            // The header cannot be deleted, nor the last column.
            after(e, "| a");
            assert_eq!(e.table_command(C::DeleteRows), Outcome::Refused);
            e.table_command(C::Sort { descending: true });
            assert_eq!(grid(e), [["a", "b"], ["3", "4"], ["1", "2"]]);
            assert_eq!(cell(e), Some((0, 0)));
        })
        .unwrap();
    }

    /// Issue #150: the dialog gave only a count of what would be lost.
    #[test]
    fn the_drop_dialog_quotes_what_is_lost() {
        let ask = |cells: &[&str]| {
            let cells: Vec<String> = cells.iter().map(|c| c.to_string()).collect();
            super::drop_question(&cells)
        };
        let (title, says) = ask(&["3"]);
        assert_eq!(title, "Drop 1 Overflow Cell?");
        assert!(says.ends_with("This text will be lost: “3”."), "{says}");
        let long = "é".repeat(61);
        let (title, says) = ask(&[&long, "", "b", "c", "d", "e", "f", "g"]);
        assert_eq!(title, "Drop 8 Overflow Cells?");
        let cut = format!("“{}…”, “b”", "é".repeat(60));
        assert!(says.contains(&cut), "{says}");
        assert!(says.ends_with("“e”, and 2 more."), "{says}");
        assert!(ask(&["", ""]).1.ends_with("They are empty."));
    }

    #[gpui_kit::test]
    fn overflow_cells_are_dropped_only_once_confirmed(cx: &mut TestAppContext) {
        let doc = "| a | b |\n|---|---|\n| 1 | 2 | 3 |\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            after(e, "| a");
            assert_eq!(e.table_command(C::InsertRowBelow), Outcome::Confirm(1));
            assert_eq!(
                e.buffer.text(),
                doc,
                "nothing changes before the user agrees"
            );
            e.cancel_structural();
            assert!(!e.confirm_structural(), "nothing is held after cancelling");
            assert_eq!(e.table_command(C::InsertRowBelow), Outcome::Confirm(1));
            assert!(e.confirm_structural());
            assert!(!e.buffer.text().contains('3'));
            e.undo();
            assert_eq!(e.buffer.text(), doc);
            // A held edit does not apply to text that changed since.
            after(e, "| a");
            assert_eq!(e.table_command(C::AppendColumn), Outcome::Confirm(1));
            e.insert("x", true);
            assert!(!e.confirm_structural());
            assert!(e.buffer.text().contains('3'));
            // Deleting the row that holds them asks nothing.
            after(e, "| 1");
            assert_eq!(e.table_command(C::DeleteRows), Outcome::Done);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn shift_arrows_select_cells_and_delete_clears_them(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            after(e, "| 1");
            // Within the text, Shift+Left selects text as usual.
            assert!(!e.extend_cells("left"));
            assert!(e.extend_cells("right"));
            assert!(e.extend_cells("down"));
            let s = e.view.cell_sel.clone().unwrap();
            assert_eq!((s.rows(), s.cols()), (1..3, 0..2));
            // The table stays a grid; Delete clears the four cells.
            assert!(e.line_view(4).table.is_some());
            e.delete(true);
            assert_eq!(grid(e), [["a", "b"], ["", ""], ["", ""]]);
            assert!(e
                .buffer
                .text()
                .starts_with("para\r\n\r\n| a | b |\r\n|---|:-:|\r\n"));
            assert!(e.buffer.text().ends_with("|\r\n\r\nend\r\n"));
            assert!(e.view.cell_sel.is_some(), "the cells stay selected");
            e.undo();
            assert_eq!(e.buffer.text(), DOC, "one undo step");
            // A plain arrow drops the selection; back on the anchor, too.
            after(e, "| 1");
            e.extend_cells("up");
            assert!(e.view.cell_sel.is_some());
            e.extend_cells("down");
            assert!(e.view.cell_sel.is_none());
            e.extend_cells("up");
            e.move_to(e.view.caret, false, false);
            assert!(e.view.cell_sel.is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn shift_arrows_at_the_tables_edge_keep_the_selection(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            // Text selected in the last column's cell, up to its end.
            let b = e.buffer.text().find("| 2").unwrap() + 2;
            e.move_to(b, false, false);
            e.move_to(b + 1, true, false);
            assert!(e.extend_cells("right"), "handled: no cell to the right");
            assert_eq!(
                (e.view.anchor, e.view.caret),
                (b, b + 1),
                "the text stays selected"
            );
            assert!(e.view.cell_sel.is_none());
            // A block of cells at the edge stays as it is.
            after(e, "| 3");
            assert!(e.extend_cells("right"));
            let caret = e.view.caret;
            assert!(e.extend_cells("down"), "the last row");
            let s = e.view.cell_sel.clone().unwrap();
            assert_eq!((s.anchor, s.head), ((2, 0), (2, 1)));
            assert_eq!(e.view.caret, caret);
            // The header row: nothing above it.
            let a = e.buffer.text().find("| a").unwrap() + 2;
            e.move_to(a, false, false);
            let caret = e.view.caret;
            assert!(e.extend_cells("up"));
            assert_eq!((e.view.caret, e.view.anchor), (caret, caret));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn commands_that_change_nothing_leave_a_compact_table_alone(cx: &mut TestAppContext) {
        let doc = "| a | b |\n|---|:-:|\n| 1 | 2 |\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            after(e, "| 1");
            for cmd in [
                // One body row: nothing to sort (the Ribbon disables these).
                C::Sort { descending: false },
                C::Sort { descending: true },
                C::MoveRow { from: 1, to: 1 },
                C::MoveColumn { from: 0, to: 0 },
                C::Align(Align::None),
            ] {
                assert_eq!(e.table_command(cmd), Outcome::Refused, "{cmd:?}");
                assert_eq!(e.buffer.text(), doc, "{cmd:?}");
                assert!(!e.buffer.is_dirty(), "{cmd:?}");
            }
            after(e, "| 2");
            assert_eq!(e.table_command(C::Align(Align::Center)), Outcome::Refused);
            assert_eq!(e.table_command(C::Align(Align::Right)), Outcome::Done);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn edits_and_view_mode_changes_drop_held_and_hover_state(cx: &mut TestAppContext) {
        let doc = "| a | b |\n|---|---|\n| 1 | 2 | 3 |\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            after(e, "| a");
            assert_eq!(e.table_command(C::InsertRowBelow), Outcome::Confirm(1));
            e.view.table_hover = Some(0);
            e.view.chrome_hover = Some((0, crate::canvas::Chrome::AddRow));
            e.insert("x", true);
            assert!(
                e.view.pending_table.is_none(),
                "an edit drops the held edit"
            );
            assert_eq!((e.view.table_hover, e.view.chrome_hover), (None, None));
            after(e, "| 1");
            e.extend_cells("right");
            assert_eq!(e.table_command(C::AppendColumn), Outcome::Confirm(1));
            e.view.table_hover = Some(0);
            e.view.grip_drag = Some(super::GripDrag {
                lines_start: 0,
                axis: super::Axis::Row,
                from: 1,
                to: 1,
            });
            e.toggle_view_mode();
            assert!(e.view.cell_sel.is_none());
            assert!(e.view.pending_table.is_none());
            assert!(e.view.grip_drag.is_none());
            assert!(e.view.table_hover.is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn deleting_a_table_leaves_the_caret_off_the_next_tables_pipe(cx: &mut TestAppContext) {
        let doc = "| a |\n|---|\n\n| b |\n|---|\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            after(e, "| a");
            assert_eq!(e.table_command(C::DeleteTable), Outcome::Done);
            assert_eq!(e.buffer.text(), "| b |\n|---|\n");
            // In the cell's text, not on its leading pipe.
            assert_eq!(e.view.caret, 2);
            assert_eq!(cell(e), Some((0, 0)));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn selected_rows_and_columns_are_deleted_together(cx: &mut TestAppContext) {
        let doc = "| a | b | c |\n|---|---|---|\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |\n| 7 | 8 | 9 |\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            after(e, "| 1");
            e.extend_cells("down");
            assert!(e.table_state().unwrap().can_delete_rows);
            e.table_command(C::DeleteRows);
            assert_eq!(grid(e), [["a", "b", "c"], ["7", "8", "9"]]);
            after(e, "| b");
            e.extend_cells("right");
            e.table_command(C::DeleteColumns);
            assert_eq!(grid(e), [["a"], ["7"]]);
            assert!(!e.table_state().unwrap().can_delete_cols);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_table_is_inserted_on_its_own_block(cx: &mut TestAppContext) {
        for (doc, at, want) in [
            (
                "",
                "",
                "| Column 1 | Column 2 |\n| -------- | -------- |\n|          |          |",
            ),
            (
                "para\nmore\nnext\n\nend",
                "pa",
                "para\nmore\nnext\n\n| Column 1 |\n| -------- |\n\nend",
            ),
            (
                "para\n\nend",
                "para\n",
                "para\n\n| Column 1 |\n| -------- |\n\nend",
            ),
            ("para", "para", "para\n\n| Column 1 |\n| -------- |"),
            // At the end, after a final line break: it is kept.
            ("para\n", "para\n", "para\n\n| Column 1 |\n| -------- |\n"),
        ] {
            let w = editor(cx, doc);
            w.update(cx, |e, _, _| {
                after(e, at);
                let (rows, cols) = if doc.is_empty() { (2, 2) } else { (1, 1) };
                assert!(e.insert_table(rows, cols));
                assert_eq!(e.buffer.text(), want, "{doc:?}");
                // The first header cell is selected, in a grid.
                assert_eq!(e.selected_text(), "Column 1");
                assert_eq!(cell(e), Some((0, 0)));
                e.undo();
                assert_eq!(e.buffer.text(), doc);
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn dropping_overflow_cells_asks_in_a_dialog(cx: &mut TestAppContext) {
        use crate::test_support::{dialog_open, press, tab_to};
        use gpui_kit::component::dialog::Confirm;
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::test::TestQueryExt as _;
        use gpui_kit::{AppContext as _, VisualTestContext};
        crate::ribbon::init_for_tests(cx);
        let doc = "| a | b |\n|---|---|\n| 1 | 2 | 3 |\n";
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let e = cx.new(|cx| {
                let mut e = Editor::open(None, cx.focus_handle());
                e.buffer = Buffer::open(doc.as_bytes()).unwrap();
                e.live.reset();
                e
            });
            *keep.borrow_mut() = Some(e.clone());
            gpui_kit::base::Root::new(e, window, cx)
        });
        let e = slot.borrow().clone().unwrap();
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        let ask = |vcx: &mut VisualTestContext| {
            vcx.update(|window, cx| {
                e.update(cx, |e, cx| {
                    after(e, "| a");
                    window.focus(&e.view.focus, cx);
                    e.run_table_command(C::InsertRowBelow, window, cx);
                });
            });
            vcx.run_until_parked();
            assert!(vcx.update(|window, cx| window.has_active_dialog(cx)));
            assert_eq!(e.read_with(vcx, |e, _| e.buffer.text()), doc);
        };
        // Cancel keeps the table as it is.
        ask(&mut vcx);
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert!(!vcx.update(|window, cx| window.has_active_dialog(cx)));
        e.read_with(&vcx, |e, _| {
            assert_eq!(e.buffer.text(), doc);
            assert!(e.view.pending_table.is_none());
        });
        // Cancelling gives the Editor the keyboard back.
        let focus = e.read_with(&vcx, |e, _| e.view.focus.clone());
        assert!(vcx.update(|window, _| focus.is_focused(window)));
        // An edit before the dialog opens: nothing is asked, nothing held.
        vcx.update(|window, cx| {
            e.update(cx, |e, cx| {
                after(e, "| a");
                e.run_table_command(C::InsertRowBelow, window, cx);
                e.insert("x", true);
            });
        });
        vcx.run_until_parked();
        assert!(!vcx.update(|window, cx| window.has_active_dialog(cx)));
        e.update(&mut vcx, |e, _| {
            assert!(e.view.pending_table.is_none());
            e.undo();
            assert_eq!(e.buffer.text(), doc);
        });
        // Two commands before the dialog opens: it is asked once.
        vcx.update(|window, cx| {
            e.update(cx, |e, cx| {
                after(e, "| a");
                window.focus(&e.view.focus, cx);
                e.run_table_command(C::InsertRowBelow, window, cx);
                e.run_table_command(C::InsertRowBelow, window, cx);
            });
        });
        vcx.run_until_parked();
        assert!(vcx.update(|window, cx| window.has_active_dialog(cx)));
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert!(!vcx.update(|window, cx| window.has_active_dialog(cx)));
        // Enter cancels: the dialog opens on Cancel, and off the buttons
        // Enter does not drop anything either.
        ask(&mut vcx);
        assert_eq!(
            vcx.update(|w, _| w.find_by_label("Cancel").focused()),
            Some(true)
        );
        press(&mut vcx, "enter");
        ask(&mut vcx);
        vcx.update(|window, cx| window.dispatch_action(Box::new(Confirm { secondary: false }), cx));
        vcx.run_until_parked();
        assert!(!dialog_open(&mut vcx));
        e.read_with(&vcx, |e, _| {
            assert_eq!(e.buffer.text(), doc);
            assert!(e.view.pending_table.is_none());
        });
        assert!(vcx.update(|window, _| focus.is_focused(window)));
        // Confirming makes the edit, dropping the Overflow Cell.
        ask(&mut vcx);
        tab_to(&mut vcx, "Drop and Change");
        press(&mut vcx, "enter");
        assert!(!dialog_open(&mut vcx));
        assert!(vcx.update(|window, _| focus.is_focused(window)));
        e.update(&mut vcx, |e, _| {
            assert_eq!(
                e.buffer.text(),
                "| a   | b   |\n| --- | --- |\n|     |     |\n| 1   | 2   |\n"
            );
            e.undo();
            assert_eq!(e.buffer.text(), doc);
        });
    }

    /// Split panes: a command in a view that is not resident (a grip
    /// dropped in the other pane) asks about the edit that view holds, and
    /// the answer makes it there. A view that stops being resident stops
    /// its grip and cell drags.
    #[gpui_kit::test]
    fn a_parked_view_asks_about_its_own_held_edit(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::{AppContext as _, VisualTestContext};
        crate::ribbon::init_for_tests(cx);
        let doc = "| a | b |\n|---|---|\n| 1 | 2 | 3 |\n";
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let e = cx.new(|cx| {
                let mut e = Editor::open(None, cx.focus_handle());
                e.buffer = Buffer::open(doc.as_bytes()).unwrap();
                e.live.reset();
                e
            });
            *keep.borrow_mut() = Some(e.clone());
            gpui_kit::base::Root::new(e, window, cx)
        });
        let e = slot.borrow().clone().unwrap();
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        let (first, other) = vcx.update(|window, cx| {
            e.update(cx, |e, cx| {
                window.focus(&e.view.focus, cx);
                let first = e.view_id();
                let other = e.add_view(window, cx);
                e.with_view(other, |e| {
                    after(e, "| a");
                    e.run_table_command(C::InsertRowBelow, window, cx);
                });
                (first, other)
            })
        });
        vcx.run_until_parked();
        assert!(vcx.update(|window, cx| window.has_active_dialog(cx)));
        crate::test_support::tab_to(&mut vcx, "Drop and Change");
        crate::test_support::press(&mut vcx, "enter");
        e.update(&mut vcx, |e, _| {
            assert_eq!(
                e.buffer.text(),
                "| a   | b   |\n| --- | --- |\n|     |     |\n| 1   | 2   |\n"
            );
            assert_eq!(e.view_id(), other, "the view that asked");
            // Drags in progress stop when another view becomes resident.
            e.view.grip_drag = Some(super::GripDrag {
                lines_start: 0,
                axis: super::Axis::Row,
                from: 0,
                to: 1,
            });
            e.view.drag_cell = Some(super::DragCell {
                lines_start: 0,
                span_start: 0,
                cell: (0, 0),
                offset: 0,
            });
            assert!(e.make_resident(first));
            let left = e.with_view(other, |e| {
                (e.view.grip_drag.is_none(), e.view.drag_cell.is_none())
            });
            assert_eq!(left, Some((true, true)));
        });
    }
}
