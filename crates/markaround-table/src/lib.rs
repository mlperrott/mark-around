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

#[derive(Debug, Clone)]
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

#[derive(Debug, Clone)]
pub struct Table {
    /// Header row, then body rows (delimiter row held separately).
    rows: Vec<Row>,
    delim: Row,
    pub aligns: Vec<Align>,
    cols: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EditError {
    OutOfRange,
    /// The edit would drop Overflow Cells; the user must confirm first.
    DropsOverflow,
}

fn split_row(text: &str, line: Range<usize>) -> Row {
    let s = text.get(line.clone()).unwrap_or("");
    // Whitespace before the first pipe and after the last is kept on edit.
    let (indent, rest) = s
        .split_at_checked(s.len() - s.trim_start().len())
        .unwrap_or(("", s));
    let inner = rest.trim_end();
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
    let t = seg.trim();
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
                .map(|s| s.trim().to_string())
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
    /// line and its replacement. Everything else is untouched.
    pub fn cell_edit(
        &self,
        row: usize,
        col: usize,
        new: &str,
    ) -> Result<(Range<usize>, String), EditError> {
        if col >= self.cols {
            return Err(EditError::OutOfRange);
        }
        let r = self.rows.get(row).ok_or(EditError::OutOfRange)?;
        let mut segs = r.segs.clone();
        while segs.len() <= col {
            segs.push(String::new());
        }
        let old = &segs[col];
        let lead_ws = if old.trim().is_empty() {
            " "
        } else {
            old.split_at_checked(old.len() - old.trim_start().len())
                .map_or("", |(lead, _)| lead)
        };
        // A raw newline would split the table; GFM uses <br> inside cells.
        let content = escape(&new.replace("\r\n", "<br>").replace(['\n', '\r'], "<br>"));
        let used = width(lead_ws) + width(&content);
        let pad = width(old).saturating_sub(used).max(1);
        segs[col] = format!("{lead_ws}{content}{}", " ".repeat(pad));
        let mut line = r.indent.clone();
        if r.lead {
            line.push('|');
        }
        line.push_str(&segs.join("|"));
        if r.trail {
            line.push('|');
        }
        line.push_str(&r.trailing_ws);
        Ok((r.line.clone(), line))
    }

    fn grid(&self) -> Vec<Vec<String>> {
        self.rows
            .iter()
            .map(|r| {
                (0..self.cols)
                    .map(|c| {
                        r.segs
                            .get(c)
                            .map(|s| s.trim().to_string())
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
        let lead = seg.len() - seg.trim_start().len();
        let start = span.start + lead;
        Some(start..start + seg.trim().len())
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
    }
}
