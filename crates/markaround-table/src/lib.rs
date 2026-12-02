//! GFM table model and serialization (ADR-0002).
//!
//! * Cell Edit: rewrites only the edited row, keeping its pipe style, padding
//!   and Overflow Cells (`Table::cell_edit`).
//! * Structural Table Edit: rewrites the whole table padded and rectangular
//!   (`Table::structural_edit`), refusing to drop Overflow Cells unless told
//!   and saying how many it would drop.

use std::ops::Range;
use unicode_width::UnicodeWidthStr;

pub mod tabular;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    /// Byte range of the line within the table text, excluding the newline.
    line: Range<usize>,
    /// Raw segments between pipes, whitespace included.
    segs: Vec<String>,
    /// Byte range of each segment within the table text.
    spans: Vec<Range<usize>>,
    lead: bool,
    trail: bool,
    /// Whitespace before the first pipe and after the last, kept on edit.
    indent: String,
    trailing_ws: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    /// Header row, then body rows (delimiter row held separately).
    rows: Vec<Row>,
    delim: Row,
    pub aligns: Vec<Align>,
    cols: usize,
}

/// A Cell Edit's one text patch: replace `line` (a row's line in the old
/// table text, without its line break) with `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellPatch {
    pub line: Range<usize>,
    pub text: String,
    /// Where the inserted text ended up in `text` (escaped); the caret goes
    /// at its end.
    pub inserted: Range<usize>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EditError {
    OutOfRange,
    /// The edit would drop this many Overflow Cells; the user must
    /// confirm first.
    DropsOverflow(usize),
    /// A Structural Table Edit that would leave the cells and alignment
    /// as they are (sorting a sorted column, moving a row onto itself,
    /// setting the alignment a column has). It is refused, so the table is
    /// not rewritten in padded form for nothing.
    NoChange,
}

/// A Structural Table Edit: a change to a table's shape or column
/// alignment. Rows count from the header (row 0); body rows from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Structural {
    /// Insert an empty body row so that it becomes row `at` (1..=rows).
    InsertRow(usize),
    /// Delete these body rows (the header cannot be deleted).
    DeleteRows(Range<usize>),
    /// Insert an empty, unaligned column so that it becomes column `at`.
    InsertCol(usize),
    /// Delete these columns; at least one column must be left.
    DeleteCols(Range<usize>),
    /// Move body row `from` so that it ends up as row `to`.
    MoveRow { from: usize, to: usize },
    /// Move column `from` (with its alignment) so that it ends up as `to`.
    MoveCol { from: usize, to: usize },
    /// Set these columns' alignment.
    Align { cols: Range<usize>, align: Align },
    /// Sort the body rows by column `col`; the header stays first.
    Sort { col: usize, descending: bool },
    /// Fill a block of cells from cell `at` (row, column) with `cells`
    /// (raw text, rows of it, escaped as a Cell Edit escapes), growing the
    /// table with empty rows and unaligned columns where the block reaches
    /// past it: spreadsheet paste.
    Fill {
        at: (usize, usize),
        cells: Vec<Vec<String>>,
    },
}

/// The order `Structural::Sort` puts two cells in: numbers before text,
/// numbers by value, text case-insensitively (then as written), and empty
/// cells last either way. Ties keep their order (the sort is stable).
fn sort_order(a: &str, b: &str, descending: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let key = |s: &str| -> (u8, f64, String) {
        let t = s.trim();
        if t.is_empty() {
            return (2, 0.0, String::new());
        }
        match t.replace(',', "").parse::<f64>() {
            Ok(n) if n.is_finite() => (0, n, String::new()),
            _ => (1, 0.0, t.to_lowercase()),
        }
    };
    let (ka, kb) = (key(a), key(b));
    if ka.0 == 2 || kb.0 == 2 {
        return ka.0.cmp(&kb.0).then(Ordering::Equal);
    }
    let o =
        ka.0.cmp(&kb.0)
            .then(ka.1.partial_cmp(&kb.1).unwrap_or(Ordering::Equal))
            .then_with(|| ka.2.cmp(&kb.2))
            .then_with(|| a.cmp(b));
    if descending {
        o.reverse()
    } else {
        o
    }
}

/// The whitespace GFM trims from a cell: ASCII space and tab (and their
/// rare relatives), never other Unicode spaces, which are cell text.
fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{b}' | '\u{c}')
}

fn trim(s: &str) -> &str {
    s.trim_matches(is_ws)
}

/// Length of `s`'s leading whitespace.
fn lead_len(s: &str) -> usize {
    s.len() - s.trim_start_matches(is_ws).len()
}

fn split_row(text: &str, line: Range<usize>) -> Row {
    let s = text.get(line.clone()).unwrap_or("");
    // Whitespace before the first pipe and after the last is kept on edit.
    let (indent, rest) = s.split_at_checked(lead_len(s)).unwrap_or(("", s));
    let inner = rest.trim_end_matches(is_ws);
    let trailing_ws = rest.split_at_checked(inner.len()).map_or("", |(_, t)| t);
    let lead = inner.starts_with('|');
    let mut body = inner.strip_prefix('|').unwrap_or(inner);
    // Where `body` starts in the table text.
    let body_at = line.start + indent.len() + usize::from(lead);
    // A trailing pipe closes the row unless an odd number of backslashes escapes it.
    let before_pipe = body
        .strip_suffix('|')
        .map_or(0, |b| b.len() - b.trim_end_matches('\\').len());
    let trail = body.ends_with('|') && before_pipe % 2 == 0;
    if trail {
        body = body.strip_suffix('|').unwrap_or(body);
    }
    let mut segs = vec![];
    let mut spans = vec![];
    let mut cur = String::new();
    let mut seg_at = body_at;
    let mut esc = false;
    for (i, c) in body.char_indices() {
        if c == '|' && !esc {
            segs.push(std::mem::take(&mut cur));
            spans.push(seg_at..body_at + i);
            seg_at = body_at + i + 1;
        } else {
            cur.push(c);
        }
        esc = c == '\\' && !esc;
    }
    segs.push(cur);
    spans.push(seg_at..body_at + body.len());
    Row {
        line,
        segs,
        spans,
        lead,
        trail,
        indent: indent.to_string(),
        trailing_ws: trailing_ws.to_string(),
    }
}

fn parse_align(seg: &str) -> Option<Align> {
    let t = trim(seg);
    let (l, r) = (t.starts_with(':'), t.ends_with(':'));
    let core = t.strip_prefix(':').unwrap_or(t);
    let core = core.strip_suffix(':').unwrap_or(core);
    if core.is_empty() || !core.bytes().all(|b| b == b'-') {
        return None;
    }
    Some(match (l, r) {
        (true, true) => Align::Center,
        (true, false) => Align::Left,
        (false, true) => Align::Right,
        _ => Align::None,
    })
}

/// Raw text as a cell's text, as a Cell Edit writes it: a line break as
/// `<br>`, a `|` as `\|`, and the whitespace GFM trims around a cell gone.
pub fn cell_source(raw: &str) -> String {
    let one_line = trim_raw(raw)
        .replace("\r\n", "<br>")
        .replace(['\n', '\r'], "<br>");
    escape(&one_line)
}

/// Raw cell text without the whitespace and line breaks around it.
fn trim_raw(raw: &str) -> &str {
    raw.trim_matches(|c| is_ws(c) || c == '\n' || c == '\r')
}

fn escape(s: &str) -> String {
    let mut out = String::new();
    let mut esc = false;
    for c in s.chars() {
        if c == '|' && !esc {
            out.push('\\');
        }
        out.push(c);
        esc = c == '\\' && !esc;
    }
    out
}

/// Whether a row line may start with `s` without a leading pipe: it starts
/// with a letter, or with digits not followed by `.` or `)` (an ordered list
/// item). Anything else (whitespace, punctuation, symbols) might open a
/// block that interrupts the table, so a deliberately simple rule says no.
fn starts_plainly(s: &str) -> bool {
    let rest = s.trim_start_matches(|c: char| c.is_ascii_digit());
    if rest.len() < s.len() {
        return !rest.starts_with(['.', ')']);
    }
    s.chars().next().is_some_and(char::is_alphabetic)
}

fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

impl Table {
    /// Parse a table block's text (as delimited by the syntax block index).
    pub fn parse(text: &str) -> Option<Table> {
        let mut lines = vec![];
        let mut pos = 0;
        for l in text.split_inclusive('\n') {
            let content = l.trim_end_matches('\n').trim_end_matches('\r');
            lines.push(pos..pos + content.len());
            pos += l.len();
        }
        if lines.len() < 2 {
            return None;
        }
        let header = split_row(text, lines[0].clone());
        if !header.lead && !header.trail && header.segs.len() < 2 {
            return None; // a lone pipe-less line is not a table row
        }
        let delim = split_row(text, lines[1].clone());
        let aligns: Option<Vec<_>> = delim.segs.iter().map(|s| parse_align(s)).collect();
        let aligns = aligns?;
        if aligns.len() != header.segs.len() {
            return None;
        }
        let cols = aligns.len();
        let mut rows = vec![header];
        rows.extend(
            lines[2..]
                .iter()
                .filter(|l| !l.is_empty())
                .map(|l| split_row(text, l.clone())),
        );
        Some(Table {
            rows,
            delim,
            aligns,
            cols,
        })
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    /// Number of rows including the header.
    pub fn rows(&self) -> usize {
        self.rows.len()
    }

    /// Cell text, trimmed. Missing cells are empty; Overflow Cells are not visible.
    pub fn cell(&self, row: usize, col: usize) -> Option<String> {
        if col >= self.cols {
            return None;
        }
        let r = self.rows.get(row)?;
        Some(
            r.segs
                .get(col)
                .map(|s| trim(s).to_string())
                .unwrap_or_default(),
        )
    }

    pub fn overflow_cells(&self) -> usize {
        self.rows
            .iter()
            .map(|r| r.segs.len().saturating_sub(self.cols))
            .sum()
    }

    /// Cell Edit: returns the byte range (in the table text) of the row's
    /// line and its replacement, with `new` as the cell's whole text.
    /// Everything else is untouched.
    pub fn cell_edit(
        &self,
        row: usize,
        col: usize,
        new: &str,
    ) -> Result<(Range<usize>, String), EditError> {
        let len = self.cell(row, col).ok_or(EditError::OutOfRange)?.len();
        let p = self.cell_splice(row, col, 0..len, new)?;
        Ok((p.line, p.text))
    }

    /// Cell Edit as a splice: replace `within` (byte offsets from the start
    /// of the cell's text, as `cell_range` gives it; it may reach into the
    /// whitespace after the text, up to the cell's next pipe) with
    /// `insert`. Only the cell's row is rewritten, keeping its indent,
    /// pipes, the other cells (Overflow Cells too) and, where it can, the
    /// cell's padding. A `|` is written as `\|`, and a line break as
    /// `<br>`, so the row keeps its cells. A missing cell is created, after
    /// empty ones for any missing before it; `within` must then be `0..0`.
    pub fn cell_splice(
        &self,
        row: usize,
        col: usize,
        within: Range<usize>,
        insert: &str,
    ) -> Result<CellPatch, EditError> {
        if col >= self.cols {
            return Err(EditError::OutOfRange);
        }
        let r = self.rows.get(row).ok_or(EditError::OutOfRange)?;
        Self::splice_row(r, col, within, insert)
    }

    /// `cell_splice` on row `r` (which need not be one of the table's: a
    /// row being rewritten cell by cell).
    fn splice_row(
        r: &Row,
        col: usize,
        within: Range<usize>,
        insert: &str,
    ) -> Result<CellPatch, EditError> {
        let mut segs = r.segs.clone();
        // Without a closing pipe, the space after the last cell is its own.
        let open_end = !r.trail && col + 1 == segs.len();
        let mut trailing_ws = r.trailing_ws.as_str();
        // Where the cell's text starts, as `cell_range` has it.
        let lead = segs.get(col).map_or(0, |s| lead_len(s));
        if open_end {
            segs[col].push_str(trailing_ws);
            trailing_ws = "";
        }
        while segs.len() <= col {
            segs.push(String::new());
        }
        let old = segs[col].clone();
        let old = old.as_str();
        // The cell's editable text: from its first character to its pipe.
        let content = old.get(lead..).unwrap_or("");
        let (Some(before), Some(after)) = (
            content.get(..within.start),
            (within.start <= within.end)
                .then(|| content.get(within.end..))
                .flatten(),
        ) else {
            return Err(EditError::OutOfRange);
        };
        // A raw line break would split the table; GFM uses <br> in cells.
        let insert = insert.replace("\r\n", "<br>").replace(['\n', '\r'], "<br>");
        let raw = format!("{before}{insert}{after}");
        // Escaping reads left to right, so the escaped prefix is a prefix
        // of the escaped whole: that is where the inserted text lands.
        let at = escape(before).len();
        let to = escape(&format!("{before}{insert}")).len();
        let escaped = escape(&raw);
        let text = escaped.trim_end_matches(is_ws);
        let lead_ws = if trim(old).is_empty() {
            " "
        } else {
            old.get(..lead).unwrap_or("")
        };
        // Keep the cell's width where the text allows. A cell written with
        // space before its pipe keeps at least one; so does one whose text
        // ends in a backslash, which would otherwise escape the pipe.
        let spaced = old.len() > lead + trim(old).len() || trim(old).is_empty();
        let min = usize::from(spaced || text.ends_with('\\'));
        // Whitespace typed at the end of the text is padding now, but the
        // caret stays after it.
        let typed = to.saturating_sub(text.len());
        let pad = width(old)
            .saturating_sub(width(lead_ws) + width(text))
            .max(min)
            .max(typed);
        segs[col] = format!("{lead_ws}{text}{}", " ".repeat(pad));
        // An empty cell needs a pipe on both sides, or it reads as indent
        // or trailing space and the row loses a cell.
        let empty = |s: Option<&String>| s.is_some_and(|s| trim(s).is_empty());
        // Without a leading pipe, the first cell starts the line: text that
        // could open a block there (`# `, `> `, `1. `, indent, ...) would end
        // the table, so it gets the pipe.
        let opens = col == 0 && !starts_plainly(&segs[0]);
        let lead = r.lead || opens || empty(segs.first());
        let trail = r.trail || empty(segs.last());
        let mut line = r.indent.clone();
        if lead {
            line.push('|');
        }
        let mut cell_at = 0;
        let piped = |i: usize| i + 1 < segs.len() || trail;
        for (i, s) in segs.iter().enumerate() {
            if i > 0 {
                line.push('|');
            }
            if i == col {
                cell_at = line.len() + lead_ws.len();
            }
            line.push_str(s);
            // A row's open last cell ending in a backslash would escape a
            // pipe written after it (when a missing cell is created).
            let slashes = s.len() - s.trim_end_matches('\\').len();
            if slashes % 2 == 1 && piped(i) {
                line.push(' ');
            }
        }
        if trail {
            line.push('|');
        }
        line.push_str(trailing_ws);
        Ok(CellPatch {
            line: r.line.clone(),
            text: line,
            inserted: cell_at + at..cell_at + to,
        })
    }

    /// The visible cell at byte `offset` of the table text: its (row,
    /// column). A cell's leading pipe and whitespace belong to it; an offset
    /// after the row's closing pipe is in its first missing cell, or its
    /// last visible one. (A missing cell of a row without a closing pipe
    /// has no offset of its own: callers keep the column themselves.) None on the delimiter row or outside the table.
    pub fn cell_at(&self, offset: usize) -> Option<(usize, usize)> {
        // Rows are in order and do not overlap: the first one not ending
        // before `offset` is the only one that may hold it.
        let row = self.rows.partition_point(|r| r.line.end < offset);
        let r = self.rows.get(row).filter(|r| r.line.start <= offset)?;
        let col = match r.spans.iter().position(|s| offset <= s.end) {
            Some(c) => c,
            // Without a closing pipe, the space after the last cell is its own.
            None if !r.trail => r.segs.len() - 1,
            None => r.segs.len(),
        };
        Some((row, col.min(self.cols - 1)))
    }

    /// Byte range (in the table text) where a caret in the cell may be:
    /// from its text's start to its closing pipe (or the line's end), so whitespace typed at the
    /// end of the text can hold the caret. None for a missing cell.
    pub fn cell_extent(&self, row: usize, col: usize) -> Option<Range<usize>> {
        let start = self.cell_range(row, col)?.start;
        let r = self.rows.get(row)?;
        let end = if !r.trail && col + 1 == r.segs.len() {
            r.line.end
        } else {
            r.spans.get(col)?.end
        };
        Some(start..end)
    }

    /// Append an empty body row in the style of the last row: its indent
    /// and cell widths. It always has outer pipes: without them its empty
    /// first and last cells would read as indent and trailing space. Returns where to insert (the end of the
    /// table's last line, in the table text) and the text to insert there,
    /// which starts with `eol`.
    pub fn append_row(&self, eol: &str) -> (usize, String) {
        let last = self.rows.last().unwrap_or(&self.delim);
        let header = self.rows.first().unwrap_or(&self.delim);
        let at = last.line.end.max(self.delim.line.end);
        let mut line = format!("{eol}{}|", last.indent);
        for c in 0..self.cols {
            if c > 0 {
                line.push('|');
            }
            let w = last
                .segs
                .get(c)
                .or(header.segs.get(c))
                .map_or(1, |s| width(s));
            line.push_str(&" ".repeat(w.max(1)));
        }
        line.push('|');
        (at, line)
    }

    /// Every row's visible cells, trimmed (escapes kept as written).
    /// Missing cells are empty; Overflow Cells are left out.
    fn grid(&self) -> Vec<Vec<String>> {
        self.rows
            .iter()
            .map(|r| {
                (0..self.cols)
                    .map(|c| {
                        r.segs
                            .get(c)
                            .map(|s| trim(s).to_string())
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .collect()
    }

    /// The whole table in padded, rectangular form: every row with a
    /// leading and a trailing pipe, a space either side of each cell, and
    /// cells padded to their column's width as its alignment puts them.
    /// Every line starts with the header's indent; lines are joined by
    /// `eol`, with none after the last.
    fn pad_all(grid: &[Vec<String>], aligns: &[Align], indent: &str, eol: &str) -> String {
        let cols = aligns.len();
        let w: Vec<usize> = (0..cols)
            .map(|c| grid.iter().map(|r| width(&r[c])).max().unwrap_or(0).max(3))
            .collect();
        let fmt_row = |r: &Vec<String>| {
            let cells: Vec<String> = (0..cols)
                .map(|c| {
                    let pad = w[c] - width(&r[c]);
                    match aligns[c] {
                        Align::Right => format!(" {}{} ", " ".repeat(pad), r[c]),
                        Align::Center => format!(
                            " {}{}{} ",
                            " ".repeat(pad / 2),
                            r[c],
                            " ".repeat(pad - pad / 2)
                        ),
                        _ => format!(" {}{} ", r[c], " ".repeat(pad)),
                    }
                })
                .collect();
            format!("{indent}|{}|", cells.join("|"))
        };
        let delim: Vec<String> = (0..cols)
            .map(|c| {
                let dashes = |n: usize| "-".repeat(w[c].saturating_sub(n));
                match aligns[c] {
                    Align::None => format!(" {} ", dashes(0)),
                    Align::Left => format!(" :{} ", dashes(1)),
                    Align::Right => format!(" {}: ", dashes(1)),
                    Align::Center => format!(" :{}: ", dashes(2)),
                }
            })
            .collect();
        let mut out = vec![fmt_row(&grid[0]), format!("{indent}|{}|", delim.join("|"))];
        out.extend(grid[1..].iter().map(fmt_row));
        out.join(eol)
    }

    /// The indent every line of a rewritten table gets: the header's, when
    /// it is plain spaces short of an indented code block; otherwise none.
    fn indent(&self) -> &str {
        let i = self.rows.first().map_or("", |r| r.indent.as_str());
        if i.len() <= 3 && i.bytes().all(|b| b == b' ') {
            i
        } else {
            ""
        }
    }

    /// Whole-table padded form (no trailing newline). Fails on Overflow Cells
    /// unless `drop_overflow` (the caller has confirmed with the user).
    pub fn serialize_padded(&self, eol: &str, drop_overflow: bool) -> Result<String, EditError> {
        let n = self.overflow_cells();
        if n > 0 && !drop_overflow {
            return Err(EditError::DropsOverflow(n));
        }
        Ok(Self::pad_all(
            &self.grid(),
            &self.aligns,
            self.indent(),
            eol,
        ))
    }

    /// How many Overflow Cells `edit` would drop: those in the rows it
    /// keeps. (A row the edit deletes goes whole, by the user's choice.)
    pub fn overflow_dropped_by(&self, edit: &Structural) -> usize {
        self.rows
            .iter()
            .enumerate()
            .filter(|(i, _)| match edit {
                Structural::DeleteRows(r) => !r.contains(i),
                _ => true,
            })
            .map(|(_, r)| r.segs.len().saturating_sub(self.cols))
            .sum()
    }

    /// A Structural Table Edit: the whole table rewritten in padded,
    /// rectangular form (`pad_all`), to replace the table's text. Cell
    /// texts are kept exactly as written, escapes included. Refused with
    /// `DropsOverflow(n)` when it would drop `n` Overflow Cells, unless
    /// `drop_overflow` says the user has confirmed; nothing is dropped
    /// otherwise.
    pub fn structural_edit(
        &self,
        edit: &Structural,
        eol: &str,
        drop_overflow: bool,
    ) -> Result<String, EditError> {
        let (rows, cols) = (self.rows.len(), self.cols);
        let mut g = self.grid();
        let mut al = self.aligns.clone();
        match edit {
            Structural::InsertRow(at) => {
                if *at < 1 || *at > rows {
                    return Err(EditError::OutOfRange);
                }
                g.insert(*at, vec![String::new(); cols]);
            }
            Structural::DeleteRows(r) => {
                if r.start < 1 || r.start >= r.end || r.end > rows {
                    return Err(EditError::OutOfRange);
                }
                g.drain(r.clone());
            }
            Structural::InsertCol(at) => {
                if *at > cols {
                    return Err(EditError::OutOfRange);
                }
                g.iter_mut().for_each(|r| r.insert(*at, String::new()));
                al.insert(*at, Align::None);
            }
            Structural::DeleteCols(r) => {
                // A table keeps at least one column.
                if r.start >= r.end || r.end > cols || r.end - r.start == cols {
                    return Err(EditError::OutOfRange);
                }
                g.iter_mut().for_each(|row| {
                    row.drain(r.clone());
                });
                al.drain(r.clone());
            }
            Structural::MoveRow { from, to } => {
                // Body rows only: the header stays the header.
                if *from < 1 || *to < 1 || *from >= rows || *to >= rows {
                    return Err(EditError::OutOfRange);
                }
                let row = g.remove(*from);
                g.insert(*to, row);
            }
            Structural::MoveCol { from, to } => {
                if *from >= cols || *to >= cols {
                    return Err(EditError::OutOfRange);
                }
                for row in &mut g {
                    let c = row.remove(*from);
                    row.insert(*to, c);
                }
                let a = al.remove(*from);
                al.insert(*to, a);
            }
            Structural::Align { cols: r, align } => {
                if r.start >= r.end || r.end > cols {
                    return Err(EditError::OutOfRange);
                }
                al[r.clone()].iter_mut().for_each(|a| *a = *align);
            }
            Structural::Sort { col, descending } => {
                if *col >= cols {
                    return Err(EditError::OutOfRange);
                }
                let desc = *descending;
                g[1..].sort_by(|a, b| sort_order(&a[*col], &b[*col], desc));
            }
            Structural::Fill { at, cells } => {
                let w = cells.iter().map(Vec::len).max().unwrap_or(0);
                let (Some(end_row), Some(end_col)) =
                    (at.0.checked_add(cells.len()), at.1.checked_add(w))
                else {
                    return Err(EditError::OutOfRange);
                };
                if at.0 >= rows || at.1 >= cols || w == 0 {
                    return Err(EditError::OutOfRange);
                }
                let width = cols.max(end_col);
                for r in &mut g {
                    r.resize(width, String::new());
                }
                al.resize(width, Align::None);
                while g.len() < end_row {
                    g.push(vec![String::new(); width]);
                }
                for (i, vals) in cells.iter().enumerate() {
                    for (j, v) in vals.iter().enumerate() {
                        g[at.0 + i][at.1 + j] = cell_source(v);
                    }
                }
            }
        }
        if al == self.aligns && g == self.grid() {
            return Err(EditError::NoChange);
        }
        let n = self.overflow_dropped_by(edit);
        if n > 0 && !drop_overflow {
            return Err(EditError::DropsOverflow(n));
        }
        Ok(Self::pad_all(&g, &al, self.indent(), eol))
    }

    /// A new table holding `cells` (raw text; the first row is the header),
    /// in the padded form a Structural Table Edit writes, unaligned, with
    /// lines joined by `eol` and none after the last. Short rows get empty
    /// cells. None without a row or a column.
    pub fn from_cells(cells: &[Vec<String>], eol: &str) -> Option<String> {
        Self::from_cells_aligned(cells, &[], eol)
    }

    /// `from_cells`, with each column aligned as `aligns` says (columns
    /// past its end are unaligned). HTML paste writes its tables so.
    pub fn from_cells_aligned(
        cells: &[Vec<String>],
        aligns: &[Align],
        eol: &str,
    ) -> Option<String> {
        let cols = cells.iter().map(Vec::len).max().unwrap_or(0);
        if cols == 0 {
            return None;
        }
        let grid: Vec<Vec<String>> = cells
            .iter()
            .map(|r| {
                let mut r: Vec<String> = r.iter().map(|c| cell_source(c)).collect();
                r.resize(cols, String::new());
                r
            })
            .collect();
        let mut aligns = aligns.to_vec();
        aligns.resize(cols, Align::None);
        Some(Self::pad_all(&grid, &aligns, "", eol))
    }

    /// Fill the block of cells from `at` (row, column) with `cells` (raw
    /// text, rows of it) as Cell Edits: each row the block touches is
    /// rewritten alone (`cell_splice` for each of its cells), keeping its
    /// indent, pipes, other cells and Overflow Cells. Returns each such
    /// row's line (in the table text, without its line break) and its new
    /// text, in row order. `OutOfRange` when the block does not fit in the
    /// table's rows and columns (that is `Structural::Fill`).
    pub fn fill_cells(
        &self,
        at: (usize, usize),
        cells: &[Vec<String>],
    ) -> Result<Vec<(Range<usize>, String)>, EditError> {
        let w = cells.iter().map(Vec::len).max().unwrap_or(0);
        let fits =
            |start: usize, n: usize, max: usize| start.checked_add(n).is_some_and(|e| e <= max);
        if cells.is_empty()
            || w == 0
            || !fits(at.0, cells.len(), self.rows.len())
            || !fits(at.1, w, self.cols)
        {
            return Err(EditError::OutOfRange);
        }
        let mut out = vec![];
        for (i, vals) in cells.iter().enumerate() {
            let orig = &self.rows[at.0 + i];
            let mut row = orig.clone();
            let mut text = None;
            for (j, v) in vals.iter().enumerate() {
                let col = at.1 + j;
                let len = row.segs.get(col).map_or(0, |s| trim(s).len());
                let p = Self::splice_row(&row, col, 0..len, trim_raw(v))?;
                row = split_row(&p.text, 0..p.text.len());
                text = Some(p.text);
            }
            if let Some(text) = text {
                out.push((orig.line.clone(), text));
            }
        }
        Ok(out)
    }

    /// Clear the text of every visible cell in `rows` × `cols`, as Cell
    /// Edits: each affected row is rewritten alone, keeping its indent,
    /// pipes, padding width, other cells and Overflow Cells; an emptied
    /// cell at an unpiped edge gets the pipe it needs. Returns each changed
    /// row's line (in the table text, without its line break) and its new
    /// text, in row order. Missing and already empty cells are left alone.
    pub fn clear_cells(
        &self,
        rows: Range<usize>,
        cols: Range<usize>,
    ) -> Result<Vec<(Range<usize>, String)>, EditError> {
        if rows.start >= rows.end || rows.end > self.rows.len() {
            return Err(EditError::OutOfRange);
        }
        if cols.start >= cols.end || cols.end > self.cols {
            return Err(EditError::OutOfRange);
        }
        let mut out = vec![];
        for r in &self.rows[rows] {
            let mut segs = r.segs.clone();
            let mut trailing_ws = r.trailing_ws.as_str();
            let last = segs.len() - 1;
            let mut changed = false;
            for c in cols.start..cols.end.min(segs.len()) {
                if trim(&segs[c]).is_empty() {
                    continue;
                }
                // Without a closing pipe, the space after the last cell is
                // its own: it goes into the cell's width.
                let mut w = width(&segs[c]);
                if c == last && !r.trail {
                    w += width(trailing_ws);
                    trailing_ws = "";
                }
                segs[c] = " ".repeat(w.max(1));
                changed = true;
            }
            if !changed {
                continue;
            }
            let empty = |s: Option<&String>| s.is_some_and(|s| trim(s).is_empty());
            let lead = r.lead || empty(segs.first());
            let trail = r.trail || empty(segs.last());
            let mut line = r.indent.clone();
            if lead {
                line.push('|');
            }
            line.push_str(&segs.join("|"));
            if trail {
                line.push('|');
            }
            line.push_str(trailing_ws);
            out.push((r.line.clone(), line));
        }
        Ok(out)
    }

    /// Byte range (in the table text) of the whole table: from its first
    /// byte to the end of its last line, without a final line break.
    pub fn text_range(&self) -> Range<usize> {
        let end = self
            .rows
            .last()
            .map_or(0, |r| r.line.end)
            .max(self.delim.line.end);
        0..end
    }

    /// Byte range (in the table text) of row `row`'s line, without its line
    /// break. Row 0 is the header; the delimiter row is not counted.
    pub fn row_line(&self, row: usize) -> Option<Range<usize>> {
        self.rows.get(row).map(|r| r.line.clone())
    }

    /// Byte range (in the table text) of a cell's visible text: its segment
    /// without the surrounding whitespace. An empty cell gives an empty
    /// range where its text would be. None for a missing cell or a column
    /// past the header's (an Overflow Cell, which is not shown).
    pub fn cell_range(&self, row: usize, col: usize) -> Option<Range<usize>> {
        if col >= self.cols {
            return None;
        }
        let r = self.rows.get(row)?;
        let (seg, span) = (r.segs.get(col)?, r.spans.get(col)?);
        let start = span.start + lead_len(seg);
        Some(start..start + trim(seg).len())
    }

    /// Delimiter row line range (useful for hit-testing).
    pub fn delimiter_line(&self) -> Range<usize> {
        self.delim.line.clone()
    }
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;

    fn strings(rows: &[&[&str]]) -> Vec<Vec<String>> {
        rows.iter()
            .map(|r| r.iter().map(|c| c.to_string()).collect())
            .collect()
    }

    #[test]
    fn a_new_table_from_cells_is_padded_and_escaped() {
        let cells = strings(&[&["Name", "Note"], &["Ada", "a|b\nnext"], &["Bob"]]);
        assert_eq!(
            Table::from_cells(&cells, "\r\n").unwrap(),
            "| Name | Note         |\r\n| ---- | ------------ |\r\n\
             | Ada  | a\\|b<br>next |\r\n| Bob  |              |"
        );
        assert_eq!(Table::from_cells(&[], "\n"), None);
    }

    #[test]
    fn filling_cells_is_cell_edits_on_their_rows() {
        let t = Table::parse(T).unwrap();
        // Rows 1 and 2, from column 0; row 2 keeps its Overflow Cell.
        let p = t
            .fill_cells((1, 0), &strings(&[&["10", "20"], &["p|q", ""]]))
            .unwrap();
        assert_eq!(
            p,
            [
                (t.row_line(1).unwrap(), "| 10 | 20 |".to_string()),
                (t.row_line(2).unwrap(), "| p\\|q |   | z |".to_string()),
            ]
        );
        assert_eq!(
            t.fill_cells((2, 1), &strings(&[&["a", "b"]])),
            Err(EditError::OutOfRange)
        );
    }

    #[test]
    fn a_fill_at_a_huge_offset_is_refused_not_a_panic() {
        let t = Table::parse(T).unwrap();
        let one = strings(&[&["x"]]);
        for at in [(usize::MAX, 0), (0, usize::MAX), (usize::MAX, usize::MAX)] {
            assert_eq!(t.fill_cells(at, &one), Err(EditError::OutOfRange));
            let edit = Structural::Fill {
                at,
                cells: one.clone(),
            };
            assert_eq!(
                t.structural_edit(&edit, "\n", false),
                Err(EditError::OutOfRange)
            );
        }
    }

    #[test]
    fn a_fill_past_the_table_grows_it() {
        let t = Table::parse("| a | b |\n|---|:-:|\n| 1 | 2 |\n").unwrap();
        let edit = Structural::Fill {
            at: (1, 1),
            cells: strings(&[&["x", "y"], &["z"]]),
        };
        assert_eq!(
            t.structural_edit(&edit, "\n", false).unwrap(),
            "| a   |  b  |     |\n| --- | :-: | --- |\n| 1   |  x  | y   |\n|     |  z  |     |"
        );
        let edit = Structural::Fill {
            at: (2, 0),
            cells: strings(&[&["x"]]),
        };
        assert_eq!(
            t.structural_edit(&edit, "\n", false),
            Err(EditError::OutOfRange)
        );
    }

    const T: &str = "| a  | b |\n|----|:-:|\n| 1  | 2 |\n| x | y | z |\n";

    #[test]
    fn parses_cells_aligns_overflow() {
        let t = Table::parse(T).unwrap();
        assert_eq!((t.rows(), t.cols()), (3, 2));
        assert_eq!(t.aligns, [Align::None, Align::Center]);
        assert_eq!(t.cell(2, 1).unwrap(), "y");
        assert_eq!(t.overflow_cells(), 1);
    }

    #[test]
    fn cell_ranges_point_at_the_cell_text() {
        let t = Table::parse(T).unwrap();
        let text = |r: usize, c: usize| t.cell_range(r, c).map(|x| &T[x]);
        assert_eq!(text(0, 0), Some("a"));
        assert_eq!(text(0, 1), Some("b"));
        assert_eq!(text(2, 1), Some("y"));
        // The Overflow Cell `z` is not a visible cell.
        assert_eq!(text(3, 2), None);
        assert_eq!(text(4, 0), None);
        assert_eq!(&T[t.row_line(1).unwrap()], "| 1  | 2 |");
        assert_eq!(t.row_line(3), None);
        // Missing cells, pipe-less rows, indents, escapes, CRLF and
        // non-ASCII text.
        let s = "  a | é \\| x |\r\n-|-\r\n `\\|` \r\n|  | b\r\n";
        let t = Table::parse(s).unwrap();
        let text = |r: usize, c: usize| t.cell_range(r, c).map(|x| &s[x]);
        assert_eq!(text(0, 0), Some("a"));
        assert_eq!(text(0, 1), Some("é \\| x"));
        assert_eq!(text(1, 0), Some("`\\|`"));
        assert_eq!(text(1, 1), None, "a missing cell");
        assert_eq!(text(2, 0), Some(""));
        assert_eq!(text(2, 1), Some("b"));
        let empty = t.cell_range(2, 0).unwrap();
        assert_eq!(&s[t.row_line(2).unwrap()][..2], "| ");
        assert!(empty.start > t.row_line(2).unwrap().start);
    }

    #[test]
    fn cell_edit_rewrites_only_row_and_keeps_overflow() {
        let t = Table::parse(T).unwrap();
        let (r, s) = t.cell_edit(2, 0, "q|r").unwrap();
        assert_eq!(&T[r.clone()], "| x | y | z |");
        assert_eq!(s, "| q\\|r | y | z |");
        let (r, s) = t.cell_edit(1, 0, "10").unwrap();
        assert_eq!(&T[r], "| 1  | 2 |");
        assert_eq!(s, "| 10 | 2 |");
    }

    #[test]
    fn whitespace_lines_and_escapes_do_not_panic_or_misparse() {
        assert!(Table::parse("| a |\n|---|\n   \n").is_some());
        assert!(Table::parse("   \n|---|\n").is_none());
        let t = Table::parse("| h |\n|---|\n| a\\\\|\n").unwrap();
        assert_eq!(t.overflow_cells(), 0);
        assert!(Table::parse("Heading\n---\n").is_none());
        assert!(Table::parse("| a |\n|:::---:::|\n").is_none());
    }

    #[test]
    fn cell_edit_keeps_indent_trailing_ws_and_turns_newlines_into_br() {
        let t = Table::parse("  | a | b |  \n|---|---|\n  | 1 | 2 |  \n").unwrap();
        let (_, s) = t.cell_edit(1, 0, "x\ny").unwrap();
        assert_eq!(s, "  | x<br>y | 2 |  ");
    }

    /// `text` with a Cell Edit's patch applied.
    fn apply(text: &str, p: &CellPatch) -> String {
        format!("{}{}{}", &text[..p.line.start], p.text, &text[p.line.end..])
    }

    #[test]
    fn splices_land_in_the_cell_and_keep_its_width() {
        let t = Table::parse(T).unwrap();
        // Typing into `1` keeps the cell's width while it fits.
        let p = t.cell_splice(1, 0, 1..1, "0").unwrap();
        assert_eq!(p.text, "| 10 | 2 |");
        assert_eq!(&p.text[p.inserted.clone()], "0");
        // A typed pipe is escaped; the caret goes after the escape.
        let p = t.cell_splice(1, 1, 0..0, "|").unwrap();
        assert_eq!(p.text, "| 1  | \\|2 |");
        assert_eq!(&p.text[p.inserted.clone()], "\\|");
        // A space typed at the end is padding, but the caret stays after it.
        let p = t.cell_splice(1, 1, 1..1, " ").unwrap();
        assert_eq!(p.text, "| 1  | 2 |");
        assert_eq!(p.inserted, 8..9);
        let p = t.cell_splice(1, 1, 1..1, "   ").unwrap();
        assert_eq!(p.text, "| 1  | 2   |");
        assert_eq!(p.inserted.end, 11);
        // Deleting the text leaves the cell's width.
        let p = t.cell_splice(2, 1, 0..1, "").unwrap();
        assert_eq!(
            apply(T, &p),
            "| a  | b |\n|----|:-:|\n| 1  | 2 |\n| x |   | z |\n"
        );
        // Out of the cell, or off a char boundary, is refused.
        assert_eq!(t.cell_splice(1, 1, 0..9, ""), Err(EditError::OutOfRange));
        let backwards = Range { start: 1, end: 0 };
        assert_eq!(
            t.cell_splice(1, 1, backwards, ""),
            Err(EditError::OutOfRange)
        );
        assert_eq!(t.cell_splice(1, 2, 0..0, ""), Err(EditError::OutOfRange));
        let u = Table::parse("|é|\n|-|\n").unwrap();
        assert_eq!(u.cell_splice(0, 0, 1..1, "x"), Err(EditError::OutOfRange));
    }

    #[test]
    fn compact_rows_stay_compact_and_missing_cells_are_created() {
        let s = "a|b\r\n-|-\r\n1\r\n";
        let t = Table::parse(s).unwrap();
        let p = t.cell_splice(0, 0, 1..1, "x").unwrap();
        assert_eq!(p.text, "ax|b");
        // A trailing backslash gets a space so it doesn't escape the pipe.
        let p = t.cell_splice(0, 0, 1..1, "\\").unwrap();
        assert_eq!(p.text, "a\\ |b");
        // `1` has no second cell: writing one adds it.
        assert_eq!(t.cell_extent(1, 1), None);
        let p = t.cell_splice(1, 1, 0..0, "2").unwrap();
        assert_eq!(apply(s, &p), "a|b\r\n-|-\r\n1| 2 \r\n");
        assert_eq!(&p.text[p.inserted.clone()], "2");
        assert_eq!(t.cell_splice(1, 1, 0..1, "2"), Err(EditError::OutOfRange));
        // Emptying a cell at an unpiped edge adds the pipe it needs.
        assert_eq!(t.cell_splice(0, 0, 0..1, "").unwrap().text, "| |b");
        assert_eq!(t.cell_splice(0, 1, 0..1, "").unwrap().text, "a| |");
    }

    /// How pulldown-cmark reads `text`: (rows, columns) when it is one
    /// table and nothing else.
    pub(crate) fn gfm_shape(text: &str) -> Option<(usize, usize)> {
        use pulldown_cmark::{Event, Parser, Tag, TagEnd};
        let mut events = Parser::new_ext(text, markaround_syntax::dialect_options());
        if !matches!(events.next(), Some(Event::Start(Tag::Table(_)))) {
            return None;
        }
        let (mut rows, mut cols, mut depth) = (0, 0, 1);
        for e in events.by_ref() {
            match e {
                Event::Start(Tag::TableHead | Tag::TableRow) if depth == 1 => rows += 1,
                Event::Start(Tag::TableCell) if rows == 1 => cols += 1,
                Event::End(TagEnd::Table) if depth == 1 => {
                    depth = 0;
                    break;
                }
                _ => {}
            }
            match e {
                Event::Start(_) => depth += 1,
                Event::End(_) => depth -= 1,
                _ => {}
            }
        }
        (depth == 0 && events.next().is_none()).then_some((rows, cols))
    }

    /// The (rows, columns) of every top-level table pulldown-cmark finds
    /// in `text`, in order.
    pub(crate) fn gfm_tables(text: &str) -> Vec<(usize, usize)> {
        use pulldown_cmark::{Event, Parser, Tag, TagEnd};
        let mut out = vec![];
        let (mut rows, mut cols, mut depth, mut in_table) = (0, 0, 0usize, false);
        for e in Parser::new_ext(text, markaround_syntax::dialect_options()) {
            match &e {
                Event::Start(Tag::Table(_)) if depth == 0 => {
                    (rows, cols, in_table) = (0, 0, true);
                }
                Event::Start(Tag::TableHead | Tag::TableRow) if in_table && depth == 1 => rows += 1,
                Event::Start(Tag::TableCell) if in_table && rows == 1 && depth == 2 => cols += 1,
                Event::End(TagEnd::Table) if depth == 1 => {
                    out.push((rows, cols));
                    in_table = false;
                }
                _ => {}
            }
            match e {
                Event::Start(_) => depth += 1,
                Event::End(_) => depth -= 1,
                _ => {}
            }
        }
        out
    }

    #[test]
    fn column_zero_of_a_pipeless_row_cannot_open_a_block() {
        let s = "a | b\n-|-\n1 | 2\nq | r\n";
        assert_eq!(gfm_shape(s), Some((3, 2)));
        let t = Table::parse(s).unwrap();
        for typed in [
            "# x", "> x", "- x", "* x", "+ x", "```", "~~~", "***", "___", "<div>", "[x]: y",
            "[^1]: y", "1. x", "2) x", "    x", "  x", " ", "\t", "=", "---",
        ] {
            for row in 0..t.rows() {
                // Replacing the cell's text, and typing at its start.
                for within in [0..1, 0..0] {
                    let p = t.cell_splice(row, 0, within.clone(), typed).unwrap();
                    let new = apply(s, &p);
                    assert_eq!(
                        gfm_shape(&new),
                        Some((3, 2)),
                        "{typed:?} {within:?} {new:?}"
                    );
                    assert_eq!(&new[..p.line.start], &s[..p.line.start]);
                }
            }
        }
        // Text that opens nothing keeps the row as it was written.
        assert_eq!(t.cell_splice(1, 0, 1..1, "x").unwrap().text, "1x | 2");
        assert_eq!(t.cell_splice(1, 0, 0..0, "é").unwrap().text, "é1 | 2");
        assert_eq!(t.cell_splice(1, 0, 1..1, "0").unwrap().text, "10 | 2");
        // A leading pipe the row already had is not doubled.
        let piped = Table::parse("| a | b\n-|-\n").unwrap();
        assert_eq!(
            piped.cell_splice(0, 0, 0..0, "# ").unwrap().text,
            "| # a | b"
        );
    }

    #[test]
    fn offsets_map_to_cells() {
        let t = Table::parse(T).unwrap();
        let at = |s: &str| t.cell_at(T.find(s).unwrap());
        assert_eq!(at("| a"), Some((0, 0)));
        assert_eq!(at("a "), Some((0, 0)));
        assert_eq!(at("| b"), Some((0, 0)), "a pipe ends the cell before it");
        assert_eq!(at(" b"), Some((0, 1)));
        assert_eq!(at("|-"), None, "the delimiter row");
        assert_eq!(at("y"), Some((2, 1)));
        assert_eq!(at("z"), Some((2, 1)), "an Overflow Cell is past the last");
        assert_eq!(t.cell_at(T.len()), None);
        let s = "|a|b|\n|-|-|\n|1|\n";
        let t = Table::parse(s).unwrap();
        assert_eq!(t.cell_at(s.len() - 1), Some((1, 1)), "the missing cell");
        assert_eq!(t.cell_extent(0, 1), Some(3..4));
    }

    #[test]
    fn appended_rows_follow_the_last_row() {
        let (at, row) = Table::parse(T).unwrap().append_row("\n");
        assert_eq!((at, row.as_str()), (T.len() - 1, "\n|   |   |"));
        let s = "  a | b\r\n ---|---\r\n  1 | 22";
        let (at, row) = Table::parse(s).unwrap().append_row("\r\n");
        assert_eq!((at, row.as_str()), (s.len(), "\r\n  |  |   |"));
        let (_, row) = Table::parse("a|\n-|\n").unwrap().append_row("\n");
        assert_eq!(row, "\n| |");
    }

    #[test]
    fn structural_edits_report_overflow_and_drop_it_once_confirmed() {
        let t = Table::parse(T).unwrap();
        let edit = Structural::InsertRow(1);
        assert_eq!(t.overflow_dropped_by(&edit), 1);
        assert_eq!(
            t.structural_edit(&edit, "\n", false),
            Err(EditError::DropsOverflow(1))
        );
        let out = t.structural_edit(&edit, "\n", true).unwrap();
        assert!(!out.contains('z'));
        // Deleting the row that holds them drops nothing the user kept.
        let del = Structural::DeleteRows(2..3);
        assert_eq!(t.overflow_dropped_by(&del), 0);
        assert_eq!(
            t.structural_edit(&del, "\n", false).unwrap(),
            "| a   |  b  |\n| --- | :-: |\n| 1   |  2  |"
        );
        assert_eq!(
            t.serialize_padded("\n", false),
            Err(EditError::DropsOverflow(1))
        );
        assert!(t
            .serialize_padded("\n", true)
            .unwrap()
            .contains("| x   |  y  |"));
    }

    fn edit(s: &str, e: Structural) -> String {
        Table::parse(s)
            .unwrap()
            .structural_edit(&e, "\n", false)
            .unwrap()
    }

    #[test]
    fn structural_edits_rewrite_the_table_padded() {
        let s = "a|b\n-|-\n1|2\n";
        assert_eq!(
            edit(
                s,
                Structural::Align {
                    cols: 1..2,
                    align: Align::Right
                }
            ),
            "| a   |   b |\n| --- | --: |\n| 1   |   2 |"
        );
        assert_eq!(
            edit(s, Structural::InsertCol(1)),
            "| a   |     | b   |\n| --- | --- | --- |\n| 1   |     | 2   |"
        );
        assert_eq!(
            edit(s, Structural::InsertRow(1)),
            "| a   | b   |\n| --- | --- |\n|     |     |\n| 1   | 2   |"
        );
        assert_eq!(
            edit(s, Structural::DeleteRows(1..2)),
            "| a   | b   |\n| --- | --- |"
        );
        assert_eq!(
            edit(s, Structural::DeleteCols(0..1)),
            "| b   |\n| --- |\n| 2   |"
        );
        let t = Table::parse(s).unwrap();
        for bad in [
            Structural::InsertRow(0),
            Structural::InsertRow(3),
            Structural::DeleteRows(0..1),
            Structural::DeleteRows(1..1),
            Structural::DeleteCols(0..2),
            Structural::MoveRow { from: 0, to: 1 },
            Structural::MoveCol { from: 2, to: 0 },
            Structural::Sort {
                col: 2,
                descending: false,
            },
        ] {
            assert_eq!(
                t.structural_edit(&bad, "\n", true),
                Err(EditError::OutOfRange),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn structural_edits_that_change_nothing_are_refused() {
        let s = "| h | i |\n|---|:-:|\n| 1 | 2 |\n";
        let t = Table::parse(s).unwrap();
        for same in [
            Structural::MoveRow { from: 1, to: 1 },
            Structural::MoveCol { from: 1, to: 1 },
            Structural::Align {
                cols: 1..2,
                align: Align::Center,
            },
            // One body row is sorted either way.
            Structural::Sort {
                col: 0,
                descending: true,
            },
        ] {
            assert_eq!(
                t.structural_edit(&same, "\n", true),
                Err(EditError::NoChange),
                "{same:?}"
            );
        }
        let sorted = Table::parse("| a |\n|---|\n| 1 |\n| 2 |\n").unwrap();
        let up = Structural::Sort {
            col: 0,
            descending: false,
        };
        assert_eq!(
            sorted.structural_edit(&up, "\n", true),
            Err(EditError::NoChange)
        );
        // Only the header: nothing to sort.
        let bare = Table::parse("a|b\n-|-\n").unwrap();
        assert_eq!(
            bare.structural_edit(&up, "\n", true),
            Err(EditError::NoChange)
        );
    }

    /// `cell_at` by binary search finds what a scan of every row finds.
    #[test]
    fn cell_at_matches_a_scan_of_the_rows() {
        for s in [
            "| a | b |\n|---|---|\n| 1 | 2 |\n| 3\n",
            "  a | b\r\n ---|---\r\n  1 | 22 | 333\r\n\r\n",
            "|a|\n|-|\n",
        ] {
            let t = Table::parse(s).unwrap();
            for offset in 0..=s.len() + 1 {
                let want = t
                    .rows
                    .iter()
                    .position(|r| r.line.start <= offset && offset <= r.line.end)
                    .map(|row| {
                        let r = &t.rows[row];
                        let col = match r.spans.iter().position(|sp| offset <= sp.end) {
                            Some(c) => c,
                            None if !r.trail => r.segs.len() - 1,
                            None => r.segs.len(),
                        };
                        (row, col.min(t.cols - 1))
                    });
                assert_eq!(t.cell_at(offset), want, "{s:?} at {offset}");
            }
        }
    }

    #[test]
    fn moves_carry_cells_and_alignment() {
        let s = "| h | i | j |\n|:--|:-:|--:|\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |\n";
        assert_eq!(
            edit(s, Structural::MoveCol { from: 0, to: 2 }),
            "|  i  |   j |   h |\n| :-: | --: | :-- |\n|  2  |   3 |   1 |\n|  5  |   6 |   4 |"
                .replace("|   h |", "| h   |")
                .replace("|   1 |", "| 1   |")
                .replace("|   4 |", "| 4   |")
        );
        let moved = edit(s, Structural::MoveRow { from: 2, to: 1 });
        let t = Table::parse(&moved).unwrap();
        assert_eq!(t.cell(1, 0).unwrap(), "4");
        assert_eq!(t.cell(2, 2).unwrap(), "3");
    }

    #[test]
    fn sorting_orders_numbers_text_and_empties() {
        let s = "| k |\n|---|\n| b |\n|  |\n| 10 |\n| A |\n| 9 |\n| 1,000 |\n";
        let col = |out: &str| {
            let t = Table::parse(out).unwrap();
            (1..t.rows())
                .map(|r| t.cell(r, 0).unwrap())
                .collect::<Vec<_>>()
        };
        let up = edit(
            s,
            Structural::Sort {
                col: 0,
                descending: false,
            },
        );
        assert_eq!(col(&up), ["9", "10", "1,000", "A", "b", ""]);
        let down = edit(
            s,
            Structural::Sort {
                col: 0,
                descending: true,
            },
        );
        assert_eq!(col(&down), ["b", "A", "1,000", "10", "9", ""]);
    }

    #[test]
    fn rewrites_keep_escapes_indent_and_line_endings() {
        let s = "  a | `\\|` |\r\n  -|-\r\n  x\\\\ | é😀 \\| y\r\n";
        let t = Table::parse(s).unwrap();
        let out = t
            .structural_edit(&Structural::InsertRow(1), "\r\n", false)
            .unwrap();
        assert!(out.split("\r\n").all(|l| l.starts_with("  |")), "{out:?}");
        assert!(!out.replace("\r\n", "").contains('\n'));
        let n = Table::parse(&out).unwrap();
        assert_eq!(n.cell(0, 1).unwrap(), "`\\|`");
        assert_eq!(n.cell(2, 0).unwrap(), "x\\\\");
        assert_eq!(n.cell(2, 1).unwrap(), "é😀 \\| y");
        assert_eq!(gfm_shape(&out), Some((3, 2)));
        // An indent of four or more is not kept (it would be code).
        let deep = Table::parse("    | a |\n|---|\n").unwrap();
        assert_eq!(deep.indent(), "");
        assert_eq!(t.text_range(), 0..s.len() - 2);
    }

    #[test]
    fn clearing_cells_rewrites_only_their_rows() {
        let t = Table::parse(T).unwrap();
        let p = t.clear_cells(1..3, 0..2).unwrap();
        assert_eq!(
            p,
            [
                (t.row_line(1).unwrap(), "|    |   |".to_string()),
                (t.row_line(2).unwrap(), "|   |   | z |".to_string()),
            ]
        );
        // Unpiped edges get their pipes; an open last cell keeps its width.
        let s = "a|b  \n-|-\n";
        let t = Table::parse(s).unwrap();
        assert_eq!(t.clear_cells(0..1, 1..2).unwrap()[0].1, "a|   |");
        assert_eq!(t.clear_cells(0..1, 0..1).unwrap()[0].1, "| |b  ");
        // Nothing to clear: no patch.
        let t = Table::parse("| |b|\n|-|-|\n").unwrap();
        assert!(t.clear_cells(0..1, 0..1).unwrap().is_empty());
        assert_eq!(t.clear_cells(0..1, 0..3), Err(EditError::OutOfRange));
    }
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod props {
    use super::*;
    use proptest::prelude::*;

    fn piece() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![
            "|", "|", " ", "  ", "a", "é", "😀", "\\", "\\|", "`", "-", ":", "\t", "**b**",
        ])
    }

    /// A cell's text in a table pulldown-cmark reads as one.
    fn gfm_cell() -> impl Strategy<Value = String> {
        prop::collection::vec(
            prop::sample::select(vec!["a", "é", "1", " ", "x y", "**b**", "`c`", "\\|"]),
            0..3,
        )
        .prop_map(|p| p.concat())
    }

    /// Raw text pasted into a cell: GFM cell text, pipes, line breaks and
    /// whitespace around it.
    fn raw_cell() -> impl Strategy<Value = String> {
        prop::collection::vec(
            prop::sample::select(vec![
                "a", "é", "1", " ", "x y", "**b**", "|", "\\", "\n", "\r\n", "\t",
            ]),
            0..4,
        )
        .prop_map(|p| p.concat())
    }

    fn row() -> impl Strategy<Value = String> {
        prop::collection::vec(piece(), 0..12).prop_map(|p| p.concat())
    }

    /// A column count and rows for a table pulldown-cmark may read as one:
    /// each row's (leading pipe, trailing pipe, indent, cells, Overflow
    /// Cells). Row 1 becomes the delimiter row.
    #[allow(clippy::type_complexity)]
    fn gfm_table(
    ) -> impl Strategy<Value = (usize, Vec<(bool, bool, usize, Vec<String>, Vec<String>)>)> {
        (
            1..4usize,
            prop::collection::vec(
                (
                    any::<bool>(),
                    any::<bool>(),
                    0..3usize,
                    prop::collection::vec(gfm_cell(), 4),
                    prop::collection::vec(gfm_cell(), 0..2),
                ),
                2..7,
            ),
        )
    }

    proptest! {
        /// Every visible cell's range lies inside its row's line, on char
        /// boundaries, and holds exactly the cell's text.
        #[test]
        fn cell_ranges_match_cells(
            head in row(),
            delim in prop::sample::select(vec!["|-|-|", "-|:-:", "---", "|:-|-:|--|"]),
            body in prop::collection::vec(row(), 0..5),
            crlf in any::<bool>(),
        ) {
            let eol = if crlf { "\r\n" } else { "\n" };
            let mut text = format!("{head}{eol}{delim}{eol}");
            for r in &body {
                text.push_str(r);
                text.push_str(eol);
            }
            let Some(t) = Table::parse(&text) else { return Ok(()) };
            for r in 0..t.rows() {
                let line = t.row_line(r).unwrap();
                for c in 0..t.cols() {
                    match t.cell_range(r, c) {
                        Some(x) => {
                            prop_assert!(line.start <= x.start && x.end <= line.end);
                            prop_assert!(text.is_char_boundary(x.start) && text.is_char_boundary(x.end));
                            prop_assert_eq!(&text[x], t.cell(r, c).unwrap());
                        }
                        None => prop_assert_eq!(t.cell(r, c).unwrap(), ""),
                    }
                }
                prop_assert_eq!(t.cell_range(r, t.cols()), None);
            }
        }

        /// A Cell Edit changes only its row: every byte outside it is the
        /// same (CRLF included), the table keeps its shape and Overflow
        /// Cells, the other cells keep their text, and the edited cell holds
        /// the spliced text with pipes escaped.
        #[test]
        fn cell_splices_touch_only_their_row(
            head in row(),
            delim in prop::sample::select(vec!["|-|-|", "-|:-:", "---", "|:-|-:|--|"]),
            body in prop::collection::vec(row(), 0..5),
            crlf in any::<bool>(),
            pick in any::<(usize, usize, usize, usize)>(),
            insert in prop::collection::vec(
                prop::sample::select(vec!["x", "|", "\\", " ", "é", "\n", "\r\n", "😀", "`"]),
                0..4,
            ),
        ) {
            let eol = if crlf { "\r\n" } else { "\n" };
            let mut text = format!("{head}{eol}{delim}{eol}");
            for r in &body {
                text.push_str(r);
                text.push_str(eol);
            }
            let Some(t) = Table::parse(&text) else { return Ok(()) };
            let (row, col) = (pick.0 % t.rows(), pick.1 % t.cols());
            let (within, content) = match t.cell_extent(row, col) {
                Some(x) => {
                    let content = text[x.clone()].to_string();
                    let bounds: Vec<usize> = (0..=content.len())
                        .filter(|&i| content.is_char_boundary(i))
                        .collect();
                    let (a, b) = (bounds[pick.2 % bounds.len()], bounds[pick.3 % bounds.len()]);
                    (a.min(b)..a.max(b), content)
                }
                None => (0..0, String::new()),
            };
            let insert = insert.concat();
            let p = t.cell_splice(row, col, within.clone(), &insert).unwrap();
            let new = format!("{}{}{}", &text[..p.line.start], p.text, &text[p.line.end..]);
            prop_assert_eq!(&text[..p.line.start], &new[..p.line.start]);
            prop_assert_eq!(&text[p.line.end..], &new[p.line.start + p.text.len()..]);
            prop_assert!(!p.text.contains(['\n', '\r']));
            prop_assert!(p.text.is_char_boundary(p.inserted.start) && p.text.is_char_boundary(p.inserted.end));
            let n = Table::parse(&new).unwrap();
            prop_assert_eq!((n.rows(), n.cols(), &n.aligns), (t.rows(), t.cols(), &t.aligns));
            let old_row = &t.rows[row];
            let new_row = &n.rows[row];
            prop_assert_eq!(new_row.segs.len(), old_row.segs.len().max(col + 1));
            for c in 0..old_row.segs.len() {
                if c != col {
                    // Unchanged, but for a space that keeps a backslash
                    // from escaping a pipe added after it.
                    let (a, b) = (&new_row.segs[c], &old_row.segs[c]);
                    prop_assert!(a == b || *a == format!("{b} "), "{:?} {:?}", a, b);
                }
            }
            for r in 0..t.rows() {
                if r != row {
                    prop_assert_eq!(&n.rows[r].segs, &t.rows[r].segs);
                }
            }
            let br = insert.replace("\r\n", "<br>").replace(['\n', '\r'], "<br>");
            let raw = format!("{}{br}{}", &content[..within.start], &content[within.end..]);
            let want = escape(&raw);
            prop_assert_eq!(n.cell(row, col).unwrap(), trim(&want));
            // The caret after the edit is in the cell, or in the whitespace
            // before its text (which may have become the row's indent).
            let caret = p.line.start + p.inserted.end;
            let x = n.cell_extent(row, col).unwrap();
            prop_assert!(caret <= x.end);
            prop_assert_eq!(n.cell_at(caret.max(x.start)), Some((row, col)));
        }

        /// A table pulldown-cmark reads as one stays one, of the same shape,
        /// whatever a Cell Edit types: block openers at a pipe-less row's
        /// start, indent, pipes, backslashes, line breaks.
        #[test]
        fn cell_splices_keep_the_table_for_pulldown_cmark(
            cols in 1..4usize,
            rows in prop::collection::vec(
                (any::<(bool, bool)>(), 0..3usize, prop::collection::vec(gfm_cell(), 4)),
                2..6,
            ),
            crlf in any::<bool>(),
            pick in any::<(usize, usize, usize, usize)>(),
            insert in prop::collection::vec(
                prop::sample::select(vec![
                    "# ", "> ", "- ", "+ ", "* ", "1. ", "3) ", "    ", " ", "\t", "x", "|",
                    "\\", "`", "```", "~~~", "<div>", "[^1]: ", "[a]: b", "***", "=", "---",
                    "\n", "é",
                ]),
                0..3,
            ),
        ) {
            let eol = if crlf { "\r\n" } else { "\n" };
            let mut text = String::new();
            for (i, ((lead, trail), indent, cells)) in rows.iter().enumerate() {
                // A one-column header needs a pipe to be a table row.
                let lead = *lead || (i == 0 && cols == 1);
                let cells: Vec<&str> = if i == 1 {
                    vec!["---"; cols]
                } else {
                    cells.iter().take(cols).map(String::as_str).collect()
                };
                text.push_str(&" ".repeat(*indent));
                text.push_str(if lead { "|" } else { "" });
                text.push_str(&cells.join("|"));
                text.push_str(if *trail { "|" } else { "" });
                text.push_str(eol);
            }
            let Some(t) = Table::parse(&text) else { return Ok(()) };
            let shape = (t.rows(), t.cols());
            if super::tests::gfm_shape(&text) != Some(shape) {
                return Ok(()); // not a table this test can say anything about
            }
            let (row, col) = (pick.0 % t.rows(), pick.1 % t.cols());
            let within = match t.cell_extent(row, col) {
                Some(x) => {
                    let content = &text[x];
                    let bounds: Vec<usize> = (0..=content.len())
                        .filter(|&i| content.is_char_boundary(i))
                        .collect();
                    let (a, b) = (bounds[pick.2 % bounds.len()], bounds[pick.3 % bounds.len()]);
                    a.min(b)..a.max(b)
                }
                None => 0..0,
            };
            let p = t.cell_splice(row, col, within, &insert.concat()).unwrap();
            let new = format!("{}{}{}", &text[..p.line.start], p.text, &text[p.line.end..]);
            prop_assert_eq!(super::tests::gfm_shape(&new), Some(shape), "{:?}", new);
        }

        /// Appending a row adds one empty row and changes no other byte.
        #[test]
        fn appended_rows_add_one_empty_row(
            head in row(),
            delim in prop::sample::select(vec!["|-|-|", "-|:-:", "---", "|:-|-:|--|"]),
            body in prop::collection::vec(row(), 0..5),
            crlf in any::<bool>(),
        ) {
            let eol = if crlf { "\r\n" } else { "\n" };
            let mut text = format!("{head}{eol}{delim}");
            for r in &body {
                text.push_str(eol);
                text.push_str(r);
            }
            let Some(t) = Table::parse(&text) else { return Ok(()) };
            let (at, row) = t.append_row(eol);
            let new = format!("{}{row}{}", &text[..at], &text[at..]);
            let n = Table::parse(&new).unwrap();
            prop_assert_eq!((n.rows(), n.cols()), (t.rows() + 1, t.cols()));
            for c in 0..t.cols() {
                prop_assert_eq!(n.cell(t.rows(), c).unwrap(), "");
            }
            prop_assert!(new.starts_with(&text[..at]) && new.ends_with(&text[at..]));
        }

        /// Every Structural Table Edit gives a table pulldown-cmark reads as
        /// one, of the shape the edit asks for, holding the cells it should
        /// (escapes and all), in the Document's line endings and the
        /// table's indent; the bytes around the table are untouched; and
        /// Overflow Cells are dropped only once confirmed.
        #[test]
        fn structural_edits_keep_cells_and_shape(
            table in gfm_table(),
            crlf in any::<bool>(),
            op in (0..9usize, any::<(usize, usize)>(), any::<bool>()),
            confirm in any::<bool>(),
            fill in prop::collection::vec(prop::collection::vec(raw_cell(), 1..3), 1..3),
        ) {
            let (cols, rows) = table;
            let eol = if crlf { "\r\n" } else { "\n" };
            let mut text = String::new();
            for (i, (lead, trail, indent, cells, extra)) in rows.iter().enumerate() {
                let lead = *lead || (i == 0 && cols == 1);
                let mut cells: Vec<&str> = if i == 1 {
                    vec!["---"; cols]
                } else {
                    cells.iter().take(cols).map(String::as_str).collect()
                };
                // Overflow Cells on body rows.
                if i >= 2 {
                    cells.extend(extra.iter().map(String::as_str));
                }
                if i > 0 {
                    text.push_str(eol);
                }
                text.push_str(&" ".repeat(*indent));
                text.push_str(if lead { "|" } else { "" });
                text.push_str(&cells.join("|"));
                text.push_str(if *trail { "|" } else { "" });
            }
            // An empty last row is a blank line: not part of the table.
            let text = text.trim_end_matches(['\r', '\n']);
            let doc_before = format!("para{eol}{eol}");
            let doc_after = format!("{eol}{eol}after{eol}");
            let doc = format!("{doc_before}{text}{doc_after}");
            let Some(t) = Table::parse(text) else { return Ok(()) };
            if super::tests::gfm_tables(&doc) != [(t.rows(), t.cols())] {
                return Ok(()); // not a table this test can say anything about
            }
            prop_assert_eq!(t.text_range(), 0..text.len());
            let (nr, nc) = (t.rows(), t.cols());
            let (a, b) = op.1;
            let edit = match op.0 {
                0 => Structural::InsertRow(1 + a % nr),
                1 if nr > 1 => {
                    let s = 1 + a % (nr - 1);
                    Structural::DeleteRows(s..s + 1 + b % (nr - s))
                }
                2 => Structural::InsertCol(a % (nc + 1)),
                3 if nc > 1 => {
                    let s = a % nc;
                    let e = (s + 1 + b % (nc - s)).min(s + nc - 1);
                    Structural::DeleteCols(s..e.max(s + 1))
                }
                4 if nr > 2 => Structural::MoveRow { from: 1 + a % (nr - 1), to: 1 + b % (nr - 1) },
                5 => Structural::MoveCol { from: a % nc, to: b % nc },
                6 => Structural::Align {
                    cols: a % nc..a % nc + 1,
                    align: [Align::None, Align::Left, Align::Center, Align::Right][b % 4],
                },
                7 => Structural::Sort { col: a % nc, descending: op.2 },
                _ => Structural::Fill { at: (a % nr, b % nc), cells: fill.clone() },
            };
            // What the cells should be: the same edit on the grid.
            let mut g: Vec<Vec<String>> = (0..nr)
                .map(|r| (0..nc).map(|c| t.cell(r, c).unwrap()).collect())
                .collect();
            let mut want_aligns = t.aligns.clone();
            match &edit {
                Structural::InsertRow(at) => g.insert(*at, vec![String::new(); nc]),
                Structural::DeleteRows(r) => { g.drain(r.clone()); }
                Structural::InsertCol(at) => {
                    g.iter_mut().for_each(|r| r.insert(*at, String::new()));
                    want_aligns.insert(*at, Align::None);
                }
                Structural::DeleteCols(r) => {
                    g.iter_mut().for_each(|row| { row.drain(r.clone()); });
                    want_aligns.drain(r.clone());
                }
                Structural::MoveRow { from, to } => {
                    let row = g.remove(*from);
                    g.insert(*to, row);
                }
                Structural::MoveCol { from, to } => {
                    for row in &mut g {
                        let c = row.remove(*from);
                        row.insert(*to, c);
                    }
                    let al = want_aligns.remove(*from);
                    want_aligns.insert(*to, al);
                }
                Structural::Align { cols, align } => {
                    want_aligns[cols.clone()].iter_mut().for_each(|x| *x = *align);
                }
                Structural::Sort { col, .. } => {
                    // Checked below as a permutation in order.
                    let _ = col;
                }
                Structural::Fill { at, cells } => {
                    let w = cells.iter().map(Vec::len).max().unwrap_or(0);
                    let width = nc.max(at.1 + w);
                    g.iter_mut().for_each(|r| r.resize(width, String::new()));
                    want_aligns.resize(width, Align::None);
                    while g.len() < at.0 + cells.len() {
                        g.push(vec![String::new(); width]);
                    }
                    for (i, r) in cells.iter().enumerate() {
                        for (j, v) in r.iter().enumerate() {
                            g[at.0 + i][at.1 + j] = cell_source(v);
                        }
                    }
                }
            }
            let dropped = t.overflow_dropped_by(&edit);
            let out = match t.structural_edit(&edit, eol, confirm) {
                // Refused only when the cells and alignment would stay.
                Err(EditError::NoChange) => {
                    let before: Vec<Vec<String>> = (0..nr)
                        .map(|r| (0..nc).map(|c| t.cell(r, c).unwrap()).collect())
                        .collect();
                    if let Structural::Sort { col, descending } = edit {
                        let mut sorted = before.clone();
                        sorted[1..].sort_by(|a, b| sort_order(&a[col], &b[col], descending));
                        prop_assert_eq!(sorted, before);
                    } else {
                        prop_assert_eq!(g, before);
                    }
                    prop_assert_eq!(&want_aligns, &t.aligns);
                    return Ok(());
                }
                Err(EditError::DropsOverflow(n)) => {
                    prop_assert!(!confirm && n > 0 && n == dropped);
                    return Ok(());
                }
                r => r.unwrap(),
            };
            prop_assert!(confirm || dropped == 0);
            prop_assert!(!out.ends_with(['\n', '\r']));
            if crlf {
                prop_assert!(!out.replace("\r\n", "").contains(['\n', '\r']));
            } else {
                prop_assert!(!out.contains('\r'));
            }
            let new_doc = format!("{doc_before}{out}{doc_after}");
            let n = Table::parse(&out).unwrap();
            prop_assert_eq!(super::tests::gfm_tables(&new_doc), vec![(n.rows(), n.cols())]);
            prop_assert_eq!(n.overflow_cells(), 0);
            prop_assert_eq!(&n.aligns, &want_aligns);
            let start = format!("{}|", t.indent());
            let piped = out.split(eol).all(|l| l.starts_with(&start) && l.ends_with('|'));
            prop_assert!(piped, "{:?}", out);
            let got: Vec<Vec<String>> = (0..n.rows())
                .map(|r| (0..n.cols()).map(|c| n.cell(r, c).unwrap()).collect())
                .collect();
            if let Structural::Sort { col, descending } = edit {
                prop_assert_eq!(&got[0], &g[0]);
                let mut a = got[1..].to_vec();
                let mut b = g[1..].to_vec();
                for w in got[1..].windows(2) {
                    prop_assert!(sort_order(&w[0][col], &w[1][col], descending).is_le());
                }
                a.sort();
                b.sort();
                prop_assert_eq!(a, b);
            } else {
                prop_assert_eq!(got, g);
            }
        }

        /// Clearing a block of cells changes only the rows it touches: every
        /// other byte (CRLF included) stays, the table keeps its shape and
        /// Overflow Cells for pulldown-cmark, the cleared cells are empty
        /// and the others keep their text.
        #[test]
        fn clearing_cells_touches_only_their_rows(
            table in gfm_table(),
            crlf in any::<bool>(),
            pick in any::<(usize, usize, usize, usize)>(),
        ) {
            let (cols, rows) = table;
            let eol = if crlf { "\r\n" } else { "\n" };
            let mut text = String::new();
            for (i, (lead, trail, indent, cells, extra)) in rows.iter().enumerate() {
                let lead = *lead || (i == 0 && cols == 1);
                let mut cells: Vec<&str> = if i == 1 {
                    vec!["---"; cols]
                } else {
                    cells.iter().take(cols).map(String::as_str).collect()
                };
                if i >= 2 {
                    cells.extend(extra.iter().map(String::as_str));
                }
                text.push_str(&" ".repeat(*indent));
                text.push_str(if lead { "|" } else { "" });
                text.push_str(&cells.join("|"));
                text.push_str(if *trail { "|" } else { "" });
                text.push_str(eol);
            }
            let Some(t) = Table::parse(&text) else { return Ok(()) };
            if super::tests::gfm_shape(&text) != Some((t.rows(), t.cols())) {
                return Ok(());
            }
            let r0 = pick.0 % t.rows();
            let r1 = r0 + 1 + pick.1 % (t.rows() - r0);
            let c0 = pick.2 % t.cols();
            let c1 = c0 + 1 + pick.3 % (t.cols() - c0);
            let patches = t.clear_cells(r0..r1, c0..c1).unwrap();
            // Applied from the bottom up, so earlier offsets hold.
            let mut new = text.clone();
            for (line, with) in patches.iter().rev() {
                prop_assert!(t.row_line(r0).unwrap().start <= line.start);
                prop_assert!(line.end <= t.row_line(r1 - 1).unwrap().end);
                prop_assert!(!with.contains(['\n', '\r']));
                new.replace_range(line.clone(), with);
            }
            if let (Some(first), Some(last)) = (patches.first(), patches.last()) {
                prop_assert_eq!(&new[..first.0.start], &text[..first.0.start]);
                let tail = text.len() - last.0.end;
                prop_assert_eq!(&new[new.len() - tail..], &text[last.0.end..]);
            } else {
                prop_assert_eq!(&new, &text);
            }
            prop_assert_eq!(super::tests::gfm_shape(&new), Some((t.rows(), t.cols())));
            let n = Table::parse(&new).unwrap();
            prop_assert_eq!(n.overflow_cells(), t.overflow_cells());
            for r in 0..t.rows() {
                for c in 0..t.cols() {
                    let cleared = (r0..r1).contains(&r) && (c0..c1).contains(&c);
                    let want = if cleared { String::new() } else { t.cell(r, c).unwrap() };
                    prop_assert_eq!(n.cell(r, c).unwrap(), want);
                }
                // Overflow Cells keep their text.
                prop_assert_eq!(
                    n.rows[r].segs.iter().skip(t.cols()).map(|s| trim(s)).collect::<Vec<_>>(),
                    t.rows[r].segs.iter().skip(t.cols()).map(|s| trim(s)).collect::<Vec<_>>()
                );
            }
        }

        /// Filling a block of cells that fits changes only the rows it
        /// touches: every other byte (CRLF included) stays, the table keeps
        /// its shape and Overflow Cells for pulldown-cmark, the filled cells
        /// hold the pasted text as a Cell Edit writes it, the others keep
        /// theirs.
        #[test]
        fn filling_cells_touches_only_their_rows(
            table in gfm_table(),
            crlf in any::<bool>(),
            pick in any::<(usize, usize)>(),
            fill in prop::collection::vec(prop::collection::vec(raw_cell(), 1..4), 1..4),
        ) {
            let (cols, rows) = table;
            let eol = if crlf { "\r\n" } else { "\n" };
            let mut text = String::new();
            for (i, (lead, trail, indent, cells, extra)) in rows.iter().enumerate() {
                let lead = *lead || (i == 0 && cols == 1);
                let mut cells: Vec<&str> = if i == 1 {
                    vec!["---"; cols]
                } else {
                    cells.iter().take(cols).map(String::as_str).collect()
                };
                if i >= 2 {
                    cells.extend(extra.iter().map(String::as_str));
                }
                text.push_str(&" ".repeat(*indent));
                text.push_str(if lead { "|" } else { "" });
                text.push_str(&cells.join("|"));
                text.push_str(if *trail { "|" } else { "" });
                text.push_str(eol);
            }
            let Some(t) = Table::parse(&text) else { return Ok(()) };
            if super::tests::gfm_shape(&text) != Some((t.rows(), t.cols())) {
                return Ok(());
            }
            let at = (pick.0 % t.rows(), pick.1 % t.cols());
            let w = fill.iter().map(Vec::len).max().unwrap_or(0);
            let fits = at.0 + fill.len() <= t.rows() && at.1 + w <= t.cols();
            let patches = match t.fill_cells(at, &fill) {
                Err(EditError::OutOfRange) if !fits => return Ok(()),
                r => r.unwrap(),
            };
            prop_assert!(fits);
            let mut new = text.clone();
            for (line, with) in patches.iter().rev() {
                prop_assert!(!with.contains(['\n', '\r']));
                new.replace_range(line.clone(), with);
            }
            let first = t.row_line(at.0).unwrap().start;
            let last = t.row_line(at.0 + fill.len() - 1).unwrap().end;
            prop_assert_eq!(&new[..first], &text[..first]);
            let tail = text.len() - last;
            prop_assert_eq!(&new[new.len() - tail..], &text[last..]);
            prop_assert_eq!(super::tests::gfm_shape(&new), Some((t.rows(), t.cols())));
            let n = Table::parse(&new).unwrap();
            prop_assert_eq!(n.overflow_cells(), t.overflow_cells());
            for r in 0..t.rows() {
                for c in 0..t.cols() {
                    let v = r.checked_sub(at.0)
                        .and_then(|i| fill.get(i))
                        .and_then(|row| c.checked_sub(at.1).and_then(|j| row.get(j)));
                    let want = v.map_or_else(|| t.cell(r, c).unwrap(), |v| cell_source(v));
                    prop_assert_eq!(n.cell(r, c).unwrap(), want, "{:?}", new);
                }
            }
        }
    }
}
