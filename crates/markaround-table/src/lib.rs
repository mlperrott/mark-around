//! GFM table model and serialization (ADR-0002).
//!
//! * Cell Edit: rewrites only the edited row, keeping its pipe style, padding
//!   and Overflow Cells (`Table::cell_edit`).
//! * Structural Table Edit: rewrites the whole table padded and rectangular
//!   (`Table::serialize_padded`), refusing to drop Overflow Cells unless told.

use std::ops::Range;
use unicode_width::UnicodeWidthStr;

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
    /// The edit would drop Overflow Cells; the user must confirm first.
    DropsOverflow,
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
        let row = self
            .rows
            .iter()
            .position(|r| r.line.start <= offset && offset <= r.line.end)?;
        let r = &self.rows[row];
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

    fn pad_all(grid: &[Vec<String>], aligns: &[Align], eol: &str) -> String {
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
            format!("|{}|", cells.join("|"))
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
        let mut out = vec![fmt_row(&grid[0]), format!("|{}|", delim.join("|"))];
        out.extend(grid[1..].iter().map(fmt_row));
        out.join(eol)
    }

    /// Whole-table padded form (no trailing newline). Fails on Overflow Cells
    /// unless `drop_overflow` (the caller has confirmed with the user).
    pub fn serialize_padded(&self, eol: &str, drop_overflow: bool) -> Result<String, EditError> {
        if self.overflow_cells() > 0 && !drop_overflow {
            return Err(EditError::DropsOverflow);
        }
        Ok(Self::pad_all(&self.grid(), &self.aligns, eol))
    }

    /// Structural edit helpers: each returns the new padded table text.
    pub fn set_align(
        &self,
        col: usize,
        a: Align,
        eol: &str,
        drop_overflow: bool,
    ) -> Result<String, EditError> {
        if col >= self.cols {
            return Err(EditError::OutOfRange);
        }
        let mut al = self.aligns.clone();
        al[col] = a;
        self.structural(self.grid(), al, eol, drop_overflow)
    }

    pub fn insert_row(
        &self,
        at: usize,
        eol: &str,
        drop_overflow: bool,
    ) -> Result<String, EditError> {
        if at < 1 || at > self.rows.len() {
            return Err(EditError::OutOfRange);
        }
        let mut g = self.grid();
        g.insert(at, vec![String::new(); self.cols]);
        self.structural(g, self.aligns.clone(), eol, drop_overflow)
    }

    pub fn delete_row(
        &self,
        at: usize,
        eol: &str,
        drop_overflow: bool,
    ) -> Result<String, EditError> {
        if at < 1 || at >= self.rows.len() {
            return Err(EditError::OutOfRange);
        }
        let mut g = self.grid();
        g.remove(at);
        self.structural(g, self.aligns.clone(), eol, drop_overflow)
    }

    pub fn insert_col(
        &self,
        at: usize,
        eol: &str,
        drop_overflow: bool,
    ) -> Result<String, EditError> {
        if at > self.cols {
            return Err(EditError::OutOfRange);
        }
        let mut g = self.grid();
        g.iter_mut().for_each(|r| r.insert(at, String::new()));
        let mut al = self.aligns.clone();
        al.insert(at, Align::None);
        self.structural(g, al, eol, drop_overflow)
    }

    pub fn delete_col(
        &self,
        at: usize,
        eol: &str,
        drop_overflow: bool,
    ) -> Result<String, EditError> {
        if at >= self.cols || self.cols == 1 {
            return Err(EditError::OutOfRange);
        }
        let mut g = self.grid();
        g.iter_mut().for_each(|r| {
            r.remove(at);
        });
        let mut al = self.aligns.clone();
        al.remove(at);
        self.structural(g, al, eol, drop_overflow)
    }

    fn structural(
        &self,
        g: Vec<Vec<String>>,
        al: Vec<Align>,
        eol: &str,
        drop_overflow: bool,
    ) -> Result<String, EditError> {
        if self.overflow_cells() > 0 && !drop_overflow {
            return Err(EditError::DropsOverflow);
        }
        Ok(Self::pad_all(&g, &al, eol))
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
    fn structural_edits_can_drop_overflow_once_confirmed() {
        let t = Table::parse(T).unwrap();
        let out = t.insert_row(1, "\n", true).unwrap();
        assert!(!out.contains('z'));
    }

    #[test]
    fn structural_edits_are_padded_and_guard_overflow() {
        let t = Table::parse(T).unwrap();
        assert_eq!(t.insert_row(1, "\n", false), Err(EditError::DropsOverflow));
        assert!(t
            .serialize_padded("\n", true)
            .unwrap()
            .contains("| x   |  y  |"));
        let clean = Table::parse("a|b\n-|-\n1|2\n").unwrap();
        assert_eq!(
            clean.set_align(1, Align::Right, "\n", false).unwrap(),
            "| a   |   b |\n| --- | --: |\n| 1   |   2 |"
        );
        let added = clean.insert_col(1, "\n", false).unwrap();
        assert_eq!(added.lines().count(), 3);
        assert_eq!(Table::parse(&added).unwrap().cols(), 3);
        assert_eq!(clean.delete_row(1, "\n", false).unwrap().lines().count(), 2);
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

    fn row() -> impl Strategy<Value = String> {
        prop::collection::vec(piece(), 0..12).prop_map(|p| p.concat())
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
    }
}
