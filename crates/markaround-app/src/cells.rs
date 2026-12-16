//! Cell Edits and cell navigation in Live Preview (PRD §4.4).
//!
//! A table stays drawn as a grid while the caret is in it. The caret is
//! still a byte offset in the text, kept inside a cell: between the start
//! of the cell's text and its closing pipe. Text typed there goes through
//! `markaround-table`'s grid model as a Cell Edit: one text patch that
//! rewrites only the cell's row (ADR-0002), with `|` escaped and line breaks
//! written as `<br>`. Tab, Shift+Tab, the arrows and Enter move between
//! cells; Tab in the last cell appends a row.
//!
//! Raw table text is edited in Source Mode, or by a selection reaching out
//! of a cell (which shows the table as text, as v0.1 did).

use crate::tables::TableModel;
use crate::text_keys::Reach;
use crate::Editor;
use std::ops::Range;
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

/// The caret's place in a grid table.
pub(crate) struct CellCursor {
    /// The table's span, from the start of its first line to the end of its
    /// last; the model's offsets are from `span.start`.
    pub span: Range<usize>,
    pub lines: Range<usize>,
    pub model: Rc<TableModel>,
    pub row: usize,
    pub col: usize,
}

impl CellCursor {
    /// Document offsets of a cell's text, or None for a missing cell.
    fn text(&self, row: usize, col: usize) -> Option<Range<usize>> {
        let r = self.model.table.cell_range(row, col)?;
        Some(self.span.start + r.start..self.span.start + r.end)
    }

    /// Document offsets a caret in a cell may take; None for a missing cell.
    pub(crate) fn extent(&self) -> Option<Range<usize>> {
        let r = self.model.table.cell_extent(self.row, self.col)?;
        Some(self.span.start + r.start..self.span.start + r.end)
    }

    /// The document line holding row `row`.
    pub(crate) fn line_of_row(&self, row: usize) -> usize {
        // Row 0 is the header; the delimiter row is the line after it.
        self.lines.start + if row == 0 { 0 } else { row + 1 }
    }

    /// Where a caret in a cell goes: the start or end of its text, or for
    /// a missing cell the end of its row's line, with the column to
    /// remember (the offset alone may not name it).
    fn place(&self, row: usize, col: usize, end: bool) -> (usize, Option<usize>) {
        match self.text(row, col) {
            Some(r) => (if end { r.end } else { r.start }, None),
            None => {
                let line = self.model.table.row_line(row).map_or(0, |l| l.end);
                (self.span.start + line, Some(col))
            }
        }
    }

    fn next(&self, row: usize, col: usize) -> Option<(usize, usize)> {
        let t = &self.model.table;
        if col + 1 < t.cols() {
            Some((row, col + 1))
        } else {
            (row + 1 < t.rows()).then_some((row + 1, 0))
        }
    }

    fn prev(&self, row: usize, col: usize) -> Option<(usize, usize)> {
        match (row, col) {
            (0, 0) => None,
            (r, 0) => Some((r - 1, self.model.table.cols() - 1)),
            (r, c) => Some((r, c - 1)),
        }
    }
}

impl Editor {
    /// The caret's cell, when it is in a table drawn as a grid.
    pub(crate) fn cell_cursor(&mut self) -> Option<CellCursor> {
        let crate::live::GridTable { span, lines, model } = self.grid_table_at(self.caret)?;
        let (row, col) = self.cell_of(&model, span.start, self.caret)?;
        Some(CellCursor {
            span,
            lines,
            model,
            row,
            col,
        })
    }

    /// Keep a lone caret in a grid table inside a cell: off a pipe, out of
    /// a row's indent or Overflow Cells, and off the delimiter row.
    pub(crate) fn settle_in_cell(&mut self) {
        if self.caret != self.anchor || self.marked.is_some() {
            return;
        }
        if let Some(to) = self.settled(self.caret) {
            self.caret = to;
            self.anchor = to;
        }
    }

    /// Where a lone caret put at `o` settles (`settle_in_cell`), if not
    /// at `o`.
    pub(crate) fn settled(&mut self, o: usize) -> Option<usize> {
        let crate::live::GridTable { span, lines, model } = self.grid_table_at(o)?;
        let to = match self.cell_of(&model, span.start, o) {
            Some((row, col)) => {
                let cur = CellCursor {
                    span,
                    lines,
                    model,
                    row,
                    col,
                };
                cur.extent().map(|x| o.clamp(x.start, x.end))
            }
            // The delimiter row: into the header's first cell.
            None => model.table.cell_range(0, 0).map(|r| span.start + r.end),
        };
        to.filter(|&to| to != o && self.buffer.is_caret_boundary(to))
    }

    /// Put the caret in a cell (see `CellCursor::place`).
    fn go_cell(&mut self, cur: &CellCursor, row: usize, col: usize, end: bool) {
        let (to, hint) = cur.place(row, col, end);
        self.move_to(to, false, false);
        if let Some(col) = hint {
            self.live.cell_hint = Some((self.caret, col));
        }
    }

    /// Route a replacement of `r` by `text` through the grid model when it
    /// falls inside one cell of a grid table: a Cell Edit. None when it is
    /// not a Cell Edit (the caller edits the text as it is); Some(None) when
    /// it is refused; otherwise where the text landed.
    pub(crate) fn cell_replace(
        &mut self,
        r: Range<usize>,
        text: &str,
        boundary: bool,
    ) -> Option<Option<Range<usize>>> {
        let crate::live::GridTable { span, model, .. } = self.grid_table_at(r.start)?;
        if r.end > span.end {
            return None;
        }
        let t = &model.table;
        let (row, col) = if r.is_empty() && r.start == self.caret {
            self.cell_of(&model, span.start, r.start)?
        } else {
            t.cell_at(r.start - span.start)?
        };
        let within = match t.cell_extent(row, col) {
            Some(x) => {
                let (mut a, mut b) = (r.start - span.start, r.end - span.start);
                if a == b && r.start == self.caret {
                    // A caret on a pipe or in the indent types into the cell.
                    // (Only the caret: any other offset outside the cell is
                    // refused below, never moved into it.)
                    a = a.clamp(x.start, x.end);
                    b = a;
                }
                if a == b && (a < x.start || a > x.end) {
                    return Some(None);
                }
                if a < x.start || b > x.end {
                    return None; // reaches out of the cell
                }
                a - x.start..b - x.start
            }
            None if r.is_empty() => 0..0,
            None => return None,
        };
        let Ok(patch) = t.cell_splice(row, col, within, text) else {
            return Some(None);
        };
        let line = span.start + patch.line.start..span.start + patch.line.end;
        let Some(old) = self.buffer.slice(line.clone()) else {
            return Some(None);
        };
        // The patch as the smallest replacement: the row's common start and
        // end stay as they are.
        let (o, n) = (old.as_bytes(), patch.text.as_bytes());
        let mut pre = o.iter().zip(n).take_while(|(a, b)| a == b).count();
        while !(old.is_char_boundary(pre) && patch.text.is_char_boundary(pre)) {
            pre -= 1;
        }
        let max_suf = o.len().min(n.len()) - pre;
        let mut suf = o
            .iter()
            .rev()
            .zip(n.iter().rev())
            .take(max_suf)
            .take_while(|(a, b)| a == b)
            .count();
        while !(old.is_char_boundary(o.len() - suf) && patch.text.is_char_boundary(n.len() - suf)) {
            suf -= 1;
        }
        let edit = line.start + pre..line.end - suf;
        let with = patch.text.get(pre..n.len() - suf).unwrap_or("");
        if edit.is_empty() && with.is_empty() {
            // Nothing changes (a space taken by the padding), but it is
            // still an edit: a word boundary for undo, and the caret moves.
            self.group_boundary(boundary);
            self.after_edit();
        } else if self.replace_raw(edit, with, boundary).is_none() {
            return Some(None);
        }
        let landed = line.start + patch.inserted.start..line.start + patch.inserted.end;
        self.caret = landed.end;
        self.anchor = landed.end;
        self.goal_x = None;
        self.follow_caret = true;
        if self.marked.is_none() {
            self.settle_in_cell();
        }
        Some(Some(landed))
    }

    /// A delete key with a caret in a grid cell: only the cell's own text
    /// is deleted: a character, or a word or to the text's start or end
    /// (`Reach::RowEdge`), stopping at the text's edges. Returns None when the
    /// caret is not in a cell, and otherwise whether something was deleted.
    pub(crate) fn cell_delete(&mut self, forward: bool, reach: Reach) -> Option<bool> {
        if self.caret != self.anchor {
            return None;
        }
        let cur = self.cell_cursor()?;
        let (Some(x), Some(text)) = (cur.extent(), cur.text(cur.row, cur.col)) else {
            return Some(false); // a missing cell holds nothing
        };
        let caret = self.caret.clamp(x.start, x.end);
        if let Some(done) = self.cell_delete_shown(forward, reach, caret, &text) {
            return Some(done);
        }
        let other = if forward {
            if caret >= text.end {
                return Some(false);
            }
            match reach {
                // A cluster can reach past the cell (a Prepend char before
                // its pipe): only the cell's part of it goes.
                Reach::Char => self.buffer.next_grapheme(caret).min(text.end),
                Reach::Word => self.buffer.next_word_end(caret).clamp(caret, text.end),
                Reach::RowEdge => text.end,
            }
        } else {
            if caret <= x.start {
                return Some(false);
            }
            // A word or more stops at the cell's text: the padding before
            // it is the row's, not the cell's.
            match reach {
                // Nor back past it (a combining mark just after a pipe).
                Reach::Char => self.buffer.prev_grapheme(caret).max(x.start),
                Reach::Word => self
                    .buffer
                    .prev_word_start(caret)
                    .clamp(text.start.min(caret), caret),
                Reach::RowEdge => text.start.min(caret),
            }
        };
        // Neither end may split an escaped pipe: each end's character
        // goes with its escape (`escape_unit`), as a lone one would.
        let (a, b) = (caret.min(other), caret.max(other));
        if a == b {
            return Some(false);
        }
        let unit = |e: &Self, r: Range<usize>| {
            if text.start <= r.start && r.end <= text.end {
                e.escape_unit(&text, r)
            } else {
                r
            }
        };
        let first = unit(self, a..self.buffer.next_char(a));
        let last = unit(self, self.buffer.prev_char(b)..b);
        let r = first.start.min(a)..last.end.max(b);
        Some(self.splice(r, "", false).is_some())
    }

    /// `cell_delete`'s word or row deletion in Live Preview, on the cell's
    /// text as drawn (`Editor::delete_shown`, `LineView::deletion`), with
    /// `caret` in cell text `text`. None when it is not one (Source Mode,
    /// a character, or nothing drawn that way within the cell's text),
    /// for the raw path.
    fn cell_delete_shown(
        &mut self,
        forward: bool,
        reach: Reach,
        caret: usize,
        text: &Range<usize>,
    ) -> Option<bool> {
        if self.live.mode != crate::live::ViewMode::Live || reach == Reach::Char {
            return None;
        }
        let line = self.buffer.line_of(caret);
        let ls = self.buffer.line_start(line);
        let view = self.line_view(line);
        let cell = view.disp_of(text.start - ls)..view.disp_of(text.end - ls);
        let dc = view.disp_of(caret - ls);
        let disp = match reach {
            Reach::RowEdge if forward => dc..cell.end.max(dc),
            Reach::RowEdge => cell.start.min(dc)..dc,
            _ => Self::shown_word(&view, dc, forward, cell),
        };
        if disp.is_empty() {
            return None;
        }
        let mut del: Vec<Range<usize>> = view
            .deletion(disp)
            .bytes
            .into_iter()
            .map(|r| (ls + r.start).max(text.start)..(ls + r.end).min(text.end))
            .filter(|r| r.start < r.end)
            .collect();
        // Neither end may split an escaped pipe (`escape_unit`).
        if let Some(first) = del.first_mut() {
            let unit = self.escape_unit(text, first.start..self.buffer.next_char(first.start));
            first.start = first.start.min(unit.start);
        }
        if let Some(last) = del.last_mut() {
            let unit = self.escape_unit(text, self.buffer.prev_char(last.end)..last.end);
            last.end = last.end.max(unit.end);
        }
        if del.is_empty() {
            return Some(false);
        }
        self.delete_ranges(&del);
        Some(true)
    }

    /// The bytes deleting the character `r` of cell text `text` must take:
    /// the splice writes a `|` as `\|`, so `\|` goes whole (from either of
    /// its bytes), and a backslash in a run escaping a pipe goes with its
    /// pair, or the pipe would be escaped again and nothing would change.
    fn escape_unit(&self, text: &Range<usize>, r: Range<usize>) -> Range<usize> {
        let Some(s) = self.buffer.slice(text.clone()) else {
            return r;
        };
        let b = s.as_bytes();
        let (at, end) = (r.start - text.start, r.end - text.start);
        // The pipe ending the run of backslashes `r` is in or just after.
        let pipe = match b.get(at) {
            Some(b'|') if end == at + 1 => at,
            Some(b'\\') if end == at + 1 => {
                let n = b[at..].iter().take_while(|&&c| c == b'\\').count();
                match b.get(at + n) {
                    Some(b'|') => at + n,
                    _ => return r,
                }
            }
            _ => return r,
        };
        let run = pipe - b[..pipe].iter().rev().take_while(|&&c| c == b'\\').count();
        if (pipe - run) % 2 == 0 {
            return r; // an unescaped pipe (not written by a Cell Edit)
        }
        let unit = if at + 1 >= pipe {
            pipe - 1..pipe + 1
        } else {
            let k = run + (at - run) / 2 * 2;
            k..k + 2
        };
        text.start + unit.start..text.start + unit.end
    }

    /// A word move (`Editor::move_word`) with the caret in a grid cell:
    /// by a word within the cell's text, and from the text's edge on to
    /// the next cell, as the plain arrow goes. A selection within the
    /// cell's text first collapses to its caret, as a word move steps from
    /// the caret outside tables too. False when the caret is not in a cell,
    /// or the selection is not within it.
    pub(crate) fn cell_word(&mut self, right: bool) -> bool {
        let Some(cur) = self.cell_cursor() else {
            return false;
        };
        let key = if right { "right" } else { "left" };
        let sel = self.sel();
        let t = cur.text(cur.row, cur.col);
        if !sel.is_empty() {
            match &t {
                Some(t) if t.start <= sel.start && sel.end <= t.end => {
                    self.anchor = self.caret;
                }
                _ => return false,
            }
        }
        let Some(t) = t else {
            return self.cell_key(key, false);
        };
        let to = if right && self.caret < t.end {
            self.buffer.next_word_end(self.caret).min(t.end)
        } else if !right && self.caret > t.start {
            self.buffer.prev_word_start(self.caret).max(t.start)
        } else {
            return self.cell_key(key, false);
        };
        self.move_to(to, false, false);
        true
    }

    /// Up or Down with the caret in a grid cell: to the next row of its
    /// text, or past the first or last, of the cell above or below, keeping
    /// to the x it started at. False when neither cell has more than one
    /// row, or there is no cell that way: `cell_key` goes by the cell then.
    pub(crate) fn cell_vertical(&mut self, down: bool, window: &gpui_kit::Window) -> bool {
        if !self.sel().is_empty() {
            return false;
        }
        let Some(cur) = self.cell_cursor() else {
            return false;
        };
        let line = cur.line_of_row(cur.row);
        let (row, x) = self.point_at(line, self.caret, window);
        let goal = self.goal_x.unwrap_or(x);
        let rows = self.cell_rows(line, cur.col, window);
        let (line, row) = if down && row + 1 < rows {
            (line, row + 1)
        } else if !down && row > 0 {
            (line, row - 1)
        } else {
            let next = if down {
                Some(cur.row + 1).filter(|&r| r < cur.model.table.rows())
            } else {
                cur.row.checked_sub(1)
            };
            let Some(next) = next.filter(|&r| cur.text(r, cur.col).is_some()) else {
                return false;
            };
            let line = cur.line_of_row(next);
            let there = self.cell_rows(line, cur.col, window);
            if rows <= 1 && there <= 1 {
                return false;
            }
            (line, if down { 0 } else { there.saturating_sub(1) })
        };
        let Some(to) = self.cell_offset(line, cur.col, row, goal, window) else {
            return false;
        };
        let to = self.buffer.grapheme_floor(to);
        self.move_to(to, false, true);
        self.goal_x = Some(goal);
        true
    }

    /// A navigation key with the caret in a grid cell: the arrows, Home and
    /// End, Enter (down a row) and Shift+Enter (`<br>`). Returns false when
    /// the key is not for the table.
    pub(crate) fn cell_key(&mut self, key: &str, shift: bool) -> bool {
        if matches!(key, "home" | "end") {
            return self.cell_row_edge(key == "end", shift);
        }
        if shift && key != "enter" {
            // Across cells, extending the selection selects cells, to edit;
            // while locked, it extends the text selection, to copy.
            return !self.locked() && self.extend_cells(key);
        }
        if !self.sel().is_empty() && key != "enter" {
            return false;
        }
        let Some(cur) = self.cell_cursor() else {
            return false;
        };
        let (row, col) = (cur.row, cur.col);
        let text = cur.text(row, col);
        let caret = self.caret;
        match key {
            "enter" if shift => {
                self.insert("<br>", true);
            }
            "left" => match &text {
                Some(t) if caret > t.start => {
                    let to = self.buffer.prev_grapheme(caret).max(t.start);
                    self.move_to(to, false, false);
                }
                _ => match cur.prev(row, col) {
                    Some((r, c)) => self.go_cell(&cur, r, c, true),
                    None if cur.span.start > 0 => {
                        let to = self.buffer.prev_char(cur.span.start);
                        self.move_to(to, false, false);
                    }
                    None => {}
                },
            },
            "right" => match &text {
                Some(t) if caret < t.end => {
                    let to = self.buffer.next_grapheme(caret).min(t.end);
                    self.move_to(to, false, false);
                }
                _ => match cur.next(row, col) {
                    Some((r, c)) => self.go_cell(&cur, r, c, false),
                    None => self.leave_below(&cur, false),
                },
            },
            "up" | "down" | "enter" => {
                let down = key != "up";
                let target = if down {
                    (row + 1 < cur.model.table.rows()).then_some(row + 1)
                } else {
                    row.checked_sub(1)
                };
                match target {
                    Some(r) if key == "enter" => self.go_cell(&cur, r, col, true),
                    Some(r) => {
                        // The same column within the cell, in grapheme
                        // clusters: never inside an accented letter or an
                        // emoji.
                        let k = text
                            .as_ref()
                            .and_then(|t| self.buffer.slice(t.start..caret.clamp(t.start, t.end)))
                            .map_or(0, |s| s.graphemes(true).count());
                        match cur.text(r, col) {
                            Some(t) => {
                                let s = self.buffer.slice(t.clone()).unwrap_or_default();
                                let at =
                                    s.grapheme_indices(true).nth(k).map_or(s.len(), |(i, _)| i);
                                self.move_to(t.start + at, false, true);
                            }
                            None => self.go_cell(&cur, r, col, true),
                        }
                    }
                    None if down => self.leave_below(&cur, key == "enter"),
                    None => {
                        if cur.lines.start > 0 {
                            let line = cur.lines.start - 1;
                            let to = self.buffer.line_end(line);
                            self.move_to(to, false, false);
                        }
                    }
                }
            }
            _ => return false,
        }
        true
    }

    /// Home or End (and Cmd+Left/Right on macOS) with the caret and any
    /// selection in one grid cell: to the start or end of the cell's text,
    /// `extend` (Shift) growing the selection only within the cell, never
    /// across its pipes. Selected cells give way to the caret's. False
    /// when the caret is not in a grid cell, or the selection reaches out
    /// of it (the table is then shown as text).
    pub(crate) fn cell_row_edge(&mut self, end: bool, extend: bool) -> bool {
        let Some(cur) = self.cell_cursor() else {
            return false;
        };
        let (Some(x), Some(text)) = (cur.extent(), cur.text(cur.row, cur.col)) else {
            // A missing cell holds nothing to go to or select.
            if !extend {
                self.go_cell(&cur, cur.row, cur.col, end);
            }
            return true;
        };
        if self.anchor < x.start || self.anchor > x.end {
            return false;
        }
        let to = if end { text.end } else { text.start };
        self.move_to(to, extend, false);
        true
    }

    /// Move the caret out of the bottom of the table, to the next line's
    /// start. With `make_room`, a table at the end of the Document gets a
    /// line break after it to move to (one undo step), so there is always a
    /// way out to type below it.
    fn leave_below(&mut self, cur: &CellCursor, make_room: bool) {
        if cur.lines.end < self.buffer.len_lines() {
            let to = self.buffer.line_start(cur.lines.end);
            self.move_to(to, false, false);
        } else if make_room {
            let eol = self.buffer.line_ending().as_str();
            let at = cur.span.end;
            if self.replace_raw(at..at, eol, true).is_some() {
                self.buffer.commit_group();
            }
        }
    }

    /// Tab (or Shift+Tab, `back`) with the caret in a grid cell: to the end
    /// of the next (previous) cell's text. Tab in the last cell appends an
    /// empty row in the table's style, as one undo step. Returns false when
    /// the caret is not in a grid cell.
    pub(crate) fn cell_tab(&mut self, back: bool) -> bool {
        if self.marked.is_some() {
            self.end_composition();
        }
        let Some(cur) = self.cell_cursor() else {
            return false;
        };
        let step = if back {
            cur.prev(cur.row, cur.col)
        } else {
            cur.next(cur.row, cur.col)
        };
        match step {
            Some((r, c)) => self.go_cell(&cur, r, c, true),
            None if back => {}
            None => {
                if self.locked() {
                    return true;
                }
                let eol = self.buffer.line_ending().as_str();
                let (at, row) = cur.model.table.append_row(eol);
                let at = cur.span.start + at;
                if self.replace_raw(at..at, &row, true).is_none() {
                    return true;
                }
                self.buffer.commit_group();
                // Into the new row's first cell.
                if let Some(cur) = self.cell_cursor() {
                    let last = cur.model.table.rows() - 1;
                    self.go_cell(&cur, last, 0, false);
                }
            }
        }
        true
    }
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use crate::Editor;
    use gpui_kit::{EntityInputHandler, TestAppContext, VisualTestContext, WindowHandle};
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

    fn text(e: &Editor) -> String {
        e.buffer.text()
    }

    /// Put the caret just after the first `s` in the text.
    fn after(e: &mut Editor, s: &str) {
        let at = text(e).find(s).unwrap() + s.len();
        e.move_to(at, false, false);
    }

    /// The caret's (row, column), if it is in a grid cell.
    fn cell(e: &mut Editor) -> Option<(usize, usize)> {
        e.cell_cursor().map(|c| (c.row, c.col))
    }

    // Lines: 0 `para`, 2 header, 3 delimiter, 4-5 body, 7 `end`.
    const DOC: &str =
        "para\r\n\r\n| a  | b |\r\n|----|---|\r\n| 1  | **2** |\r\n| x | y | z |\r\n\r\nend\r\n";

    #[gpui_kit::test]
    fn typing_in_a_cell_rewrites_only_its_row(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            after(e, "| 1");
            assert_eq!(cell(e), Some((1, 0)));
            e.insert("0", true);
            e.insert("|", false);
            // The table stays a grid with the caret in it.
            assert!(e.line_view(4).table.is_some());
            let want = DOC.replace("| 1  |", "| 10\\| |");
            assert_eq!(text(e), want);
            assert_eq!(e.caret, want.find("\\| |").unwrap() + 2);
            assert_eq!(cell(e), Some((1, 0)));
            // CRLF and every byte outside the row are as they were.
            let bytes = e.buffer.save_bytes();
            let row = want.find("| 10").unwrap();
            assert_eq!(&bytes[..row], &DOC.as_bytes()[..row]);
            let tail = DOC.find("\r\n| x").unwrap();
            assert!(bytes.ends_with(&DOC.as_bytes()[tail..]));
            // One undo step, back to the file as it was.
            e.undo();
            assert_eq!(text(e), DOC);
            assert!(!e.buffer.is_dirty());
            assert_eq!(cell(e), Some((1, 0)), "undo leaves the caret in the cell");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn cell_edits_are_undone_cell_by_cell(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            after(e, "| a");
            e.insert("A", true);
            assert!(e.cell_tab(false));
            assert_eq!(cell(e), Some((0, 1)));
            e.insert("B", false);
            assert_eq!(
                &text(e)[6..],
                &DOC.replace("| a  | b |", "| aA | bB |")[6..]
            );
            e.undo();
            assert_eq!(text(e), DOC.replace("| a  |", "| aA |"));
            e.undo();
            assert_eq!(text(e), DOC);
            e.redo();
            e.redo();
            assert_eq!(text(e), DOC.replace("| a  | b |", "| aA | bB |"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn tab_moves_through_cells_and_appends_a_row(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            after(e, "| a");
            let mut seen = vec![];
            for _ in 0..5 {
                assert!(e.cell_tab(false));
                seen.push(cell(e).unwrap());
            }
            assert_eq!(seen, [(0, 1), (1, 0), (1, 1), (2, 0), (2, 1)]);
            // At the end of the cell's text, with inline syntax.
            e.cell_tab(true);
            e.cell_tab(true);
            assert_eq!(e.caret, DOC.find("**2**").unwrap() + 5);
            e.cell_tab(false);
            e.cell_tab(false);
            // The last cell: a new row, in the last row's style.
            assert!(e.cell_tab(false));
            let grown = DOC.replace("| z |\r\n", "| z |\r\n|   |   |\r\n");
            assert_eq!(text(e), grown);
            assert_eq!(cell(e), Some((3, 0)));
            e.insert("new", true);
            assert!(text(e).contains("| z |\r\n| new |   |\r\n"));
            e.undo();
            assert_eq!(text(e), grown);
            e.undo();
            assert_eq!(text(e), DOC, "the appended row is one undo step");
            // Shift+Tab stops at the first cell; outside a table Tab is text.
            after(e, "| a");
            assert!(e.cell_tab(true));
            assert_eq!(cell(e), Some((0, 0)));
            e.move_to(0, false, false);
            assert!(!e.cell_tab(false));
            assert!(!e.cell_tab(true));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn arrows_cross_cells_and_leave_the_table(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            let header = DOC.find("| a").unwrap();
            after(e, "| ");
            assert_eq!(e.caret, header + 2);
            // Left at the first cell leaves the table, to the line above.
            assert!(e.cell_key("left", false));
            assert_eq!(e.caret, header - 2);
            assert!(!e.cell_key("left", false), "not in a table");
            e.move_to(header + 2, false, false);
            assert!(e.cell_key("right", false));
            assert_eq!(e.caret, header + 3);
            assert!(e.cell_key("right", false));
            assert_eq!(cell(e), Some((0, 1)));
            assert_eq!(e.caret, DOC.find("b |").unwrap());
            assert!(e.cell_key("left", false));
            assert_eq!(e.caret, header + 3, "back to the end of `a`");
            // Down keeps the column, skipping the delimiter row.
            assert!(e.cell_key("down", false));
            assert_eq!(cell(e), Some((1, 0)));
            assert_eq!(e.caret, DOC.find("1 ").unwrap() + 1);
            assert!(e.cell_key("up", false));
            assert_eq!(cell(e), Some((0, 0)));
            assert!(e.cell_key("up", false));
            assert_eq!(e.caret, header - 2, "out of the top");
            // Home and End are the cell's text.
            after(e, "**2");
            assert!(e.cell_key("home", false));
            assert_eq!(e.caret, DOC.find("**2").unwrap());
            assert!(e.cell_key("end", false));
            assert_eq!(e.caret, DOC.find("**2").unwrap() + 5);
            // Right from the last cell leaves at the bottom.
            after(e, "| y");
            assert!(e.cell_key("right", false));
            assert_eq!(cell(e), None);
            assert_eq!(e.caret, DOC.find("z |\r\n").unwrap() + 5);
            // Shift+arrows extend the selection as text.
            after(e, "| y");
            assert!(!e.cell_key("left", true));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn word_moves_stay_in_a_cell_then_cross_to_the_next(cx: &mut TestAppContext) {
        let doc = "| one two | b |\n|---|---|\n| 1 | 2 |\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            after(e, "| ");
            e.move_word(true, false);
            assert_eq!(e.caret, doc.find(" two").unwrap());
            e.move_word(true, false);
            assert_eq!(e.caret, doc.find(" | b").unwrap(), "the end of the text");
            // From the text's end, on to the next cell, not over the pipe.
            e.move_word(true, false);
            assert_eq!(cell(e), Some((0, 1)));
            assert_eq!(e.caret, doc.find("b |").unwrap());
            e.move_word(false, false);
            assert_eq!(cell(e), Some((0, 0)));
            e.move_word(false, false);
            assert_eq!(e.caret, doc.find("two").unwrap());
            // With Shift, the selection grows as text.
            e.move_word(true, true);
            assert_eq!(e.selected_text(), "two");
            // Without it, a selection in the cell steps on from its caret:
            // here at the text's end, so on to the next cell.
            e.move_word(true, false);
            assert_eq!(cell(e), Some((0, 1)));
            assert_eq!(e.caret, doc.find("b |").unwrap());
            assert!(e.sel().is_empty());
            // And within the text, by a word, from a selection made either
            // way.
            let one = doc.find("one").unwrap();
            e.select_range(one..one + 3);
            e.move_word(true, false);
            assert_eq!(e.caret, doc.find(" | b").unwrap());
            assert!(e.sel().is_empty());
            e.select_range(one + 4..one + 7);
            std::mem::swap(&mut e.anchor, &mut e.caret);
            e.move_word(false, false);
            assert_eq!((e.anchor, e.caret), (one, one));
        })
        .unwrap();
    }

    /// Ctrl+Shift+Right (Alt+Shift+Right on macOS) selects by word, and
    /// Ctrl+Shift+Left shrinks the selection back, over punctuation, a
    /// CRLF and multibyte text.
    #[gpui_kit::test]
    fn word_keys_move_and_select(cx: &mut TestAppContext) {
        let doc = "héllo, wörld\r\n日本 x\r\n";
        let w = editor(cx, doc);
        let cx = &mut VisualTestContext::from_window(w.into(), cx);
        w.update(cx, |e, window, cx| window.focus(&e.focus, cx))
            .unwrap();
        let m = if cfg!(target_os = "macos") {
            "alt"
        } else {
            "ctrl"
        };
        let state = |cx: &mut VisualTestContext| {
            w.update(cx, |e, _, _| (e.anchor, e.caret, e.selected_text()))
                .unwrap()
        };
        cx.simulate_keystrokes(&format!("{m}-shift-right"));
        assert_eq!(state(cx), (0, 6, "héllo".into()));
        cx.simulate_keystrokes(&format!("{m}-shift-right {m}-shift-right"));
        assert_eq!(state(cx), (0, 14, "héllo, wörld".into()));
        // The line break is one stop: CR and LF together.
        cx.simulate_keystrokes(&format!("{m}-shift-right"));
        assert_eq!(state(cx), (0, 16, "héllo, wörld\r\n".into()));
        cx.simulate_keystrokes(&format!("{m}-shift-right"));
        assert_eq!(state(cx).1, 22);
        cx.simulate_keystrokes(&format!("{m}-shift-left {m}-shift-left"));
        assert_eq!(state(cx), (0, 14, "héllo, wörld".into()));
        cx.simulate_keystrokes(&format!("{m}-shift-left"));
        assert_eq!(state(cx), (0, 8, "héllo, ".into()));
        // Without Shift, the caret moves and the selection goes.
        cx.simulate_keystrokes(&format!("{m}-left"));
        assert_eq!(state(cx), (6, 6, String::new()));
        cx.simulate_keystrokes(&format!("{m}-right {m}-right"));
        assert_eq!(state(cx), (14, 14, String::new()));
        w.update(cx, |e, _, _| assert_eq!(text(e), doc)).unwrap();
    }

    #[gpui_kit::test]
    fn enter_moves_down_and_shift_enter_breaks_the_line(cx: &mut TestAppContext) {
        // The table ends the Document, without a final line break.
        let doc = "| a | b |\n|---|---|\n| 1 | 2 |";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            after(e, "| a");
            assert!(e.cell_key("enter", false));
            assert_eq!(cell(e), Some((1, 0)));
            assert!(e.cell_key("enter", true));
            assert_eq!(text(e), "| a | b |\n|---|---|\n| 1<br> | 2 |");
            assert_eq!(cell(e), Some((1, 0)));
            // Enter in the last row makes a line to type on below.
            assert!(e.cell_key("enter", false));
            assert_eq!(text(e), "| a | b |\n|---|---|\n| 1<br> | 2 |\n");
            assert_eq!((cell(e), e.caret), (None, e.buffer.len_bytes()));
            e.undo();
            assert_eq!(text(e), "| a | b |\n|---|---|\n| 1<br> | 2 |");
            // A pasted line break is `<br>` too.
            after(e, "| a");
            e.insert("x\r\ny", true);
            assert!(text(e).starts_with("| ax<br>y | b |\n"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn deleting_stays_inside_the_cell(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            after(e, "| ");
            e.delete(false);
            assert_eq!(text(e), DOC, "Backspace at a cell's start");
            after(e, "| a");
            e.delete(true);
            assert_eq!(text(e), DOC, "Delete at a cell's end");
            e.delete(false);
            assert_eq!(text(e), DOC.replace("| a  |", "|    |"));
            assert_eq!(cell(e), Some((0, 0)));
            e.insert("q", true);
            assert_eq!(text(e), DOC.replace("| a  |", "| q  |"));
            // A selection inside a cell keeps the grid and is replaced.
            after(e, "| x");
            e.move_to(e.caret - 1, true, false);
            assert!(e.line_view(5).table.is_some());
            e.insert("XY", true);
            assert!(text(e).contains("| XY | y | z |"));
            // One reaching out of the cell shows the table as text.
            e.move_to(e.caret + 5, true, false);
            assert!(e.line_view(5).table.is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn missing_cells_can_be_reached_and_filled(cx: &mut TestAppContext) {
        let doc = "| a | b | c |\n|---|---|---|\n| 1\n\nend\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            after(e, "| 1");
            assert!(e.cell_tab(false));
            assert_eq!(cell(e), Some((1, 1)));
            assert!(e.cell_tab(false));
            assert_eq!(cell(e), Some((1, 2)));
            e.insert("3", true);
            assert_eq!(text(e), "| a | b | c |\n|---|---|---|\n| 1|| 3 \n\nend\n");
            assert_eq!(cell(e), Some((1, 2)));
            e.undo();
            assert_eq!(text(e), doc);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn composition_in_a_cell_is_one_cell_edit(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, win, cx| {
            after(e, "| x");
            e.replace_and_mark_text_in_range(None, "に", None, win, cx);
            assert_eq!(e.marked, Some(e.caret - 3..e.caret));
            assert!(e.line_view(5).table.is_some(), "the grid stays up");
            e.replace_and_mark_text_in_range(None, "日本", None, win, cx);
            e.replace_text_in_range(None, "日本", win, cx);
            assert_eq!(e.marked, None);
            assert!(text(e).contains("| x日本 | y | z |"));
            assert_eq!(cell(e), Some((2, 0)));
            e.undo();
            assert_eq!(text(e), DOC);
            // Cancelled, it leaves the Document clean.
            after(e, "| x");
            e.replace_and_mark_text_in_range(None, "|", None, win, cx);
            assert!(text(e).contains("| x\\| | y"));
            e.replace_and_mark_text_in_range(None, "", None, win, cx);
            assert_eq!(text(e), DOC);
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn an_escaped_pipe_is_deleted_whole(cx: &mut TestAppContext) {
        let doc = "| a\\|b | c |\n|---|---|\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            // Delete before `\|`, Backspace after it, and either from
            // between its two bytes, take both.
            for (at, forward) in [(0, true), (2, false), (1, true), (1, false)] {
                e.move_to(doc.find("\\|").unwrap() + at, false, false);
                e.delete(forward);
                // The cell keeps its width.
                assert_eq!(text(e), doc.replace("a\\|b", "ab  "), "at {at} {forward}");
                e.undo();
                assert_eq!(text(e), doc);
            }
            // In a run of backslashes before a pipe, an escaped backslash
            // goes as a pair.
            let doc = "| a\\\\\\|b | c |\n|---|---|\n";
            e.buffer = Buffer::open(doc.as_bytes()).unwrap();
            e.live.reset();
            e.move_to(doc.find('\\').unwrap(), false, false);
            e.delete(true);
            assert_eq!(text(e), doc.replace("a\\\\\\|b", "a\\|b  "));
        })
        .unwrap();
    }

    /// Backspace and Delete take a grapheme cluster only as far as the
    /// cell reaches (bug: a combining mark just after a pipe, or a Prepend
    /// char just before one, is one cluster with the pipe, and the delete
    /// fell through to a raw edit that took the pipe too).
    #[gpui_kit::test]
    fn a_cluster_across_a_pipe_is_deleted_only_within_the_cell(cx: &mut TestAppContext) {
        let doc = "|\u{301}a | b\u{600}|\n|---|---|\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            e.move_to(doc.find('a').unwrap(), false, false);
            assert_eq!(cell(e), Some((0, 0)));
            e.delete(false);
            let t = text(e);
            assert!(!t.contains('\u{301}'), "{t:?}");
            assert_eq!(t.matches('|').count(), 6, "{t:?}");
            assert!(e.line_view(0).table.is_some(), "{t:?}");
            e.undo();
            assert_eq!(text(e), doc);
            e.move_to(doc.find('\u{600}').unwrap(), false, false);
            assert_eq!(cell(e), Some((0, 1)));
            e.delete(true);
            let t = text(e);
            assert!(!t.contains('\u{600}'), "{t:?}");
            assert_eq!(t.matches('|').count(), 6, "{t:?}");
            assert!(e.line_view(0).table.is_some(), "{t:?}");
        })
        .unwrap();
    }

    /// Up and Down between cells keep the column in grapheme clusters
    /// (bug: they counted chars, landing between a letter and its accent).
    #[gpui_kit::test]
    fn up_and_down_keep_the_column_in_clusters(cx: &mut TestAppContext) {
        let doc = "| e\u{301}e\u{301}x | b |\n|---|---|\n| abcd | c |\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            e.move_to(doc.find("abcd").unwrap() + 2, false, false);
            assert!(e.cell_key("up", false));
            assert_eq!(e.caret, doc.find('x').unwrap(), "after two clusters");
            assert!(e.cell_key("down", false));
            assert_eq!(e.caret, doc.find("cd").unwrap());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_space_taken_by_padding_still_ends_a_word(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            after(e, "| a");
            e.insert("x", false);
            // The space is padding now: no byte changes, but it is a word
            // boundary for undo.
            e.insert(" ", true);
            assert_eq!(text(e), DOC.replace("| a  |", "| ax |"));
            e.insert("y", false);
            assert_eq!(text(e), DOC.replace("| a  |", "| ax y |"));
            e.undo();
            assert_eq!(text(e), DOC.replace("| a  |", "| ax |"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn ribbon_commands_in_a_cell(cx: &mut TestAppContext) {
        use markaround_syntax::commands::Command;
        let doc = "| a ||\n|---|---|\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            // Block commands would edit the row's line start: refused.
            after(e, "| a");
            for cmd in [
                Command::Heading(1),
                Command::Blockquote,
                Command::BulletedList,
            ] {
                e.run_command(cmd);
                assert_eq!(text(e), doc, "{cmd:?}");
            }
            // Bold in an empty cell: the caret lands between the markers,
            // although the cell gains its padding.
            assert!(e.cell_tab(false));
            assert_eq!(cell(e), Some((0, 1)));
            e.run_command(Command::Bold);
            assert_eq!(text(e), "| a | **** |\n|---|---|\n");
            assert_eq!((e.anchor, e.caret), (8, 8));
            e.insert("b", false);
            assert_eq!(text(e), "| a | **b** |\n|---|---|\n");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn ime_selection_follows_the_escaped_text(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, win, cx| {
            after(e, "| x");
            let x = e.caret;
            // The IME puts its caret after `|`, which is written `\|`.
            e.replace_and_mark_text_in_range(None, "|に", Some(1..1), win, cx);
            assert!(text(e).contains("| x\\|に | y"));
            assert_eq!((e.anchor, e.caret), (x + 2, x + 2));
            e.replace_and_mark_text_in_range(None, "a\nb", Some(3..3), win, cx);
            assert!(text(e).contains("| xa<br>b | y"));
            assert_eq!(e.caret, x + 6);
            // Cancelled, the caret is back in the cell.
            e.replace_and_mark_text_in_range(None, "", None, win, cx);
            assert_eq!(text(e), DOC);
            let c = e.cell_cursor().unwrap();
            let ext = c.extent().unwrap();
            assert!(ext.start <= e.caret && e.caret <= ext.end);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn an_opened_document_has_its_caret_in_a_cell(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.md");
        std::fs::write(&path, "| a | b |\n|---|---|\n").unwrap();
        let w = cx.add_window(move |_, cx| Editor::open(Some(path), cx.focus_handle()));
        w.update(cx, |e, _, _| {
            assert_eq!(e.caret, 2, "off the leading pipe");
            assert_eq!(e.anchor, 2);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn source_mode_edits_the_raw_text(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            e.toggle_view_mode();
            after(e, "| 1");
            assert_eq!(cell(e), None);
            e.insert("|", true);
            assert_eq!(text(e), DOC.replace("| 1  |", "| 1|  |"));
            assert!(!e.cell_tab(false));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn keys_reach_the_table(cx: &mut TestAppContext) {
        cx.update(crate::bind_editor_keys);
        let w = editor(cx, DOC);
        let cx = &mut VisualTestContext::from_window(w.into(), cx);
        w.update(cx, |e, window, cx| {
            after(e, "| a");
            window.focus(&e.focus, cx);
        })
        .unwrap();
        cx.simulate_keystrokes("tab");
        assert_eq!(w.update(cx, |e, _, _| cell(e)).unwrap(), Some((0, 1)));
        cx.simulate_keystrokes("shift-tab right");
        assert_eq!(w.update(cx, |e, _, _| cell(e)).unwrap(), Some((0, 1)));
        cx.simulate_keystrokes("enter");
        assert_eq!(w.update(cx, |e, _, _| cell(e)).unwrap(), Some((1, 1)));
    }

    /// Random typing, moving, Ribbon commands and undoing in a table: the text around it is
    /// never touched, it stays a table of the same width, the caret stays
    /// in a cell, and undoing everything gives back the file.
    #[gpui_kit::test]
    fn random_cell_editing_keeps_the_table_and_the_text_around_it(cx: &mut TestAppContext) {
        let head = "# Doc\r\n\r\npara é\r\n\r\n";
        let table = "| a | b `\\|` |  c\r\n|:--|--:|---|\r\n| 1 | **2** | 3 | 4 |\r\n|  x |\r\n";
        let tail = "\r\nafter\r\n";
        let doc = format!("{head}{table}{tail}");
        let pieces = ["x", "|", "é", " ", "\\", "😀", "**", "`", "<", "\r\n"];
        let keys = ["left", "right", "up", "down", "home", "end", "enter"];
        use markaround_syntax::commands::Command;
        let commands = [
            Command::Bold,
            Command::Italic,
            Command::InlineCode,
            Command::Strikethrough,
            Command::Heading(2),
            Command::BulletedList,
            Command::Blockquote,
        ];
        for seed in 0..24u64 {
            let w = editor(cx, &doc);
            w.update(cx, |e, _, _| {
                after(e, "| a");
                let mut rng = seed.wrapping_mul(0x9e3779b97f4a7c15) | 1;
                let mut next = |n: usize| {
                    rng ^= rng << 13;
                    rng ^= rng >> 7;
                    rng ^= rng << 17;
                    (rng % n as u64) as usize
                };
                for step in 0..150 {
                    match next(11) {
                        0..=3 => e.insert(pieces[next(pieces.len())], next(3) == 0),
                        10 => e.run_command(commands[next(commands.len())]),
                        4 => e.delete(next(2) == 0),
                        5 => {
                            e.cell_tab(next(3) == 0);
                        }
                        6 => e.undo(),
                        _ => {
                            let k = keys[next(keys.len())];
                            if k != "enter" || next(4) == 0 {
                                e.cell_key(k, false);
                            }
                        }
                    }
                    if cell(e).is_none() {
                        // Out of the table: back into its first cell.
                        e.move_to(head.len() + 2, false, false);
                    }
                    let t = text(e);
                    let ctx = format!("seed {seed} step {step}: {t:?}");
                    assert!(t.starts_with(head), "{ctx}");
                    assert!(t.ends_with(tail) || t.ends_with("\r\n"), "{ctx}");
                    let end = t.len() - tail.len();
                    assert!(t[..end].ends_with("\r\n"), "{ctx}");
                    let body = &t[head.len()..end - 2];
                    let m = crate::tables::TableModel::build(body);
                    let m = m.unwrap_or_else(|| panic!("not a table: {ctx}"));
                    assert_eq!(m.table.cols(), 3, "{ctx}");
                    assert!(e.line_view(4).table.is_some(), "{ctx}");
                    let c = e.cell_cursor().unwrap_or_else(|| panic!("{ctx}"));
                    if let Some(x) = c.extent() {
                        assert!(x.start <= e.caret && e.caret <= x.end, "{ctx}");
                    }
                    assert!(e.buffer.is_caret_boundary(e.caret), "{ctx}");
                }
                while e.buffer.undo().is_some() {}
                e.live.reset();
                assert_eq!(text(e), doc, "seed {seed}");
            })
            .unwrap();
        }
    }
}
