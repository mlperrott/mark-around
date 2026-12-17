//! Tabular text: TSV as spreadsheets put it on the clipboard, and CSV
//! (RFC 4180), read into a grid of cells for smart paste and the
//! CSV/TSV to Table command (PRD 4.4, 4.5).
//!
//! Detection is conservative: prose with commas must not become a table.
//! The rules, with `\r\n`, `\r` and `\n` all line breaks and one final
//! line break dropped:
//!
//! * At least two columns, and every row the same number of them.
//! * Text with a tab is read as TSV first. Excel, Numbers, LibreOffice and
//!   Google Sheets quote a cell holding a tab, a line break or a quote
//!   (`"a""b"`); a field that only looks quoted is read as written. When
//!   that leaves a field with an odd number of quotes and the text is
//!   strict CSV, it is CSV with tabs in quoted fields.
//! * Otherwise, CSV by RFC 4180, strictly: a quote inside an unquoted field,
//!   or text after a closing quote, means it is not CSV.
//! * For paste (`Mode::Paste`), CSV also needs two rows or more, no unquoted
//!   field may start or end with whitespace (prose puts a space after its
//!   commas), no field may look like the rest of a number with thousands
//!   separators (`1,000 people`, `Area: 2,500`), no unquoted field may leave
//!   a bracket open or close one it did not open (`f(1,2)` is code), and no
//!   column may be empty in every row (text indented with a tab is not a
//!   table). Text longer than `PASTE_MAX` is never smart pasted.
//! * For the command (`Mode::Convert`), the user has chosen the text: one
//!   row is enough, and spaces around unquoted CSV fields are trimmed.
//!
//! The reader makes one pass over the text without copying it, and stops
//! at the first field or row that breaks a rule.

use std::borrow::Cow;

/// Rows of cells, as raw text (not yet escaped for a GFM table).
pub type Grid = Vec<Vec<String>>;

/// The most text smart paste reads as a table (or a block of cells);
/// longer text is pasted as it is.
pub const PASTE_MAX: usize = 1 << 20;

/// Which rules `detect` applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Clipboard text pasted outside a table: strict.
    Paste,
    /// Text the user asked to convert (CSV/TSV to Table).
    Convert,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Field<'a> {
    text: Cow<'a, str>,
    quoted: bool,
}

/// How `split` reads the text.
#[derive(Debug, Clone, Copy)]
struct Rules {
    delim: u8,
    /// A stray quote, or text after a closing quote, refuses the text
    /// (CSV); otherwise a field that is not well quoted is taken as
    /// written, up to the next delimiter (TSV).
    strict: bool,
    /// Every row as wide as the first, which has two fields or more.
    rect: bool,
    /// Refuse fields that read as prose or code (`csv`'s paste rules).
    prose: bool,
}

const TSV_CELLS: Rules = Rules {
    delim: b'\t',
    strict: false,
    rect: false,
    prose: false,
};

/// Where `b` ends without one final line break.
fn body_end(b: &[u8]) -> usize {
    if b.ends_with(b"\r\n") {
        b.len() - 2
    } else if b.ends_with(b"\n") || b.ends_with(b"\r") {
        b.len() - 1
    } else {
        b.len()
    }
}

fn is_break(c: u8) -> bool {
    c == b'\n' || c == b'\r'
}

/// The quoted field whose opening quote is at `i`, its doubled quotes
/// undone and its line breaks as `\n`, and where it ends (after its
/// closing quote). None when it is not closed before `end`.
fn quoted(text: &str, i: usize, end: usize) -> Option<(Field<'_>, usize)> {
    let b = text.as_bytes();
    let mut s = String::new();
    let (mut run, mut j) = (i + 1, i + 1);
    while j < end {
        match b[j] {
            b'"' => {
                s.push_str(text.get(run..j)?);
                if j + 1 < end && b[j + 1] == b'"' {
                    s.push('"');
                    j += 2;
                    run = j;
                    continue;
                }
                let f = Field {
                    text: Cow::Owned(s),
                    quoted: true,
                };
                return Some((f, j + 1));
            }
            b'\r' => {
                s.push_str(text.get(run..j)?);
                s.push('\n');
                j += if j + 1 < end && b[j + 1] == b'\n' {
                    2
                } else {
                    1
                };
                run = j;
            }
            _ => j += 1,
        }
    }
    None
}

/// Split `text` (one final line break dropped) into rows of fields under
/// `r`. Quoted fields may hold the delimiter, line breaks and doubled
/// quotes. None as soon as a rule fails.
fn split(text: &str, r: Rules) -> Option<Vec<Vec<Field<'_>>>> {
    let b = text.as_bytes();
    let end = body_end(b);
    let mut rows = vec![];
    let mut row: Vec<Field> = vec![];
    let mut width = None;
    let mut i = 0;
    loop {
        // One field, starting at `i`.
        let mut field = None;
        if i < end && b[i] == b'"' {
            match quoted(text, i, end) {
                Some((f, k)) if k == end || b[k] == r.delim || is_break(b[k]) => {
                    field = Some(f);
                    i = k;
                }
                _ if r.strict => return None,
                _ => {} // read as written below
            }
        }
        let field = match field {
            Some(f) => f,
            None => {
                let start = i;
                while i < end && b[i] != r.delim && !is_break(b[i]) {
                    if r.strict && b[i] == b'"' {
                        return None;
                    }
                    i += 1;
                }
                Field {
                    text: Cow::Borrowed(text.get(start..i)?),
                    quoted: false,
                }
            }
        };
        if r.prose && !plausible(row.last(), &field) {
            return None;
        }
        row.push(field);
        if r.rect && width.is_some_and(|w| row.len() > w) {
            return None;
        }
        if i < end && b[i] == r.delim {
            i += 1;
            continue;
        }
        // The row ends here: at a line break, or at the end of the text.
        if r.rect {
            match width {
                None if row.len() < 2 => return None,
                None => width = Some(row.len()),
                Some(w) if row.len() != w => return None,
                Some(_) => {}
            }
        }
        rows.push(std::mem::take(&mut row));
        if i >= end {
            return Some(rows);
        }
        i += if b[i] == b'\r' && i + 1 < end && b[i + 1] == b'\n' {
            2
        } else {
            1
        };
    }
}

fn cells(rows: Vec<Vec<Field>>) -> Grid {
    rows.into_iter()
        .map(|r| r.into_iter().map(|f| f.text.into_owned()).collect())
        .collect()
}

/// Some column is empty in every row.
fn empty_column(rows: &[Vec<Field>]) -> bool {
    let w = rows.first().map_or(0, Vec::len);
    (0..w).any(|c| rows.iter().all(|r| r[c].text.trim().is_empty()))
}

/// `b` reads as the tail of a number with thousands separators after `a`:
/// `a` ends in a digit and `b` starts with exactly three digits
/// (`1,000 people`, `Area: 2,500`).
fn thousands(a: &Field, b: &Field) -> bool {
    if a.quoted || b.quoted || !a.text.ends_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    b.text.bytes().take_while(u8::is_ascii_digit).count() == 3
}

/// Every bracket in `s` closes one it opened, and all are closed.
fn balanced(s: &str) -> bool {
    let mut open = vec![];
    for c in s.bytes() {
        match c {
            b'(' | b'[' | b'{' => open.push(c),
            b')' | b']' | b'}' => {
                let want = match c {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                if open.pop() != Some(want) {
                    return false;
                }
            }
            _ => {}
        }
    }
    open.is_empty()
}

/// `f`, after `prev` in its row, could be a pasted CSV field rather than
/// prose or code split at a comma.
fn plausible(prev: Option<&Field>, f: &Field) -> bool {
    if f.quoted {
        return true;
    }
    f.text.trim() == f.text && balanced(&f.text) && !prev.is_some_and(|p| thousands(p, f))
}

/// An unquoted field with an odd number of quotes: a quoted CSV field
/// that a tab inside it split.
fn half_quoted(rows: &[Vec<Field>]) -> bool {
    rows.iter()
        .flatten()
        .any(|f| !f.quoted && f.text.bytes().filter(|&c| c == b'"').count() % 2 == 1)
}

fn tsv(text: &str, mode: Mode) -> Option<Vec<Vec<Field<'_>>>> {
    let rules = Rules {
        rect: true,
        ..TSV_CELLS
    };
    let rows = split(text, rules)?;
    if mode == Mode::Paste && empty_column(&rows) {
        return None;
    }
    Some(rows)
}

fn csv(text: &str, mode: Mode) -> Option<Grid> {
    let paste = mode == Mode::Paste;
    let rules = Rules {
        delim: b',',
        strict: true,
        rect: true,
        prose: paste,
    };
    let mut rows = split(text, rules)?;
    if paste && (rows.len() < 2 || empty_column(&rows)) {
        return None;
    }
    if !paste {
        for f in rows.iter_mut().flatten().filter(|f| !f.quoted) {
            if f.text.trim() != f.text {
                f.text = Cow::Owned(f.text.trim().to_string());
            }
        }
    }
    Some(cells(rows))
}

/// `text` as a table, when it is TSV or CSV under `mode`'s rules (see the
/// module docs). Rows are all the same width, at least two columns.
pub fn detect(text: &str, mode: Mode) -> Option<Grid> {
    if text.is_empty() || (mode == Mode::Paste && text.len() > PASTE_MAX) {
        return None;
    }
    if text.contains('\t') {
        if let Some(rows) = tsv(text, mode) {
            if half_quoted(&rows) {
                if let Some(g) = csv(text, mode) {
                    return Some(g);
                }
            }
            return Some(cells(rows));
        }
    }
    csv(text, mode)
}

/// One column of cells as a spreadsheet copies it, when some cell is
/// quoted and every quoted cell needed it (it holds a quote, a tab or a
/// line break). Prose lines that only look quoted are not this.
fn quoted_column(text: &str) -> Option<Grid> {
    let rows = split(
        text,
        Rules {
            strict: true,
            ..TSV_CELLS
        },
    )?;
    let mut any = false;
    for f in rows.iter().flatten().filter(|f| f.quoted) {
        if !f.text.contains(['"', '\t', '\n']) {
            return None;
        }
        any = true;
    }
    any.then(|| cells(rows))
}

/// `body` (no final line break) split into lines, one cell each.
fn lines(body: &str) -> Grid {
    let b = body.as_bytes();
    let mut out = vec![];
    let (mut start, mut i) = (0, 0);
    while i < b.len() {
        if is_break(b[i]) {
            out.push(vec![body.get(start..i).unwrap_or_default().to_string()]);
            i += if b[i] == b'\r' && b.get(i + 1) == Some(&b'\n') {
                2
            } else {
                1
            };
            start = i;
        } else {
            i += 1;
        }
    }
    out.push(vec![body.get(start..).unwrap_or_default().to_string()]);
    out
}

/// Text pasted into a table cell, as a block of cells to fill
/// spreadsheet-style: Some when it holds a tab or a line break (after one
/// final line break is dropped), read as TSV, or as CSV when that is what
/// it clearly is (`detect`'s paste rules), or else as one column: of
/// cells a spreadsheet quoted, or of lines. Short rows are padded with
/// empty cells. None for text that belongs in one cell, and for text
/// longer than `PASTE_MAX`.
pub fn cell_block(text: &str) -> Option<Grid> {
    if text.len() > PASTE_MAX {
        return None;
    }
    let body = text.get(..body_end(text.as_bytes()))?;
    let mut g = if body.contains('\t') {
        cells(split(text, TSV_CELLS)?)
    } else if body.contains(['\n', '\r']) {
        csv(text, Mode::Paste)
            .or_else(|| quoted_column(text))
            .unwrap_or_else(|| lines(body))
    } else {
        // One cell; a dropped final line break (a spreadsheet's single
        // cell) still makes it a block of one.
        if body.len() == text.len() {
            return None;
        }
        quoted_column(text).unwrap_or_else(|| vec![vec![body.to_string()]])
    };
    let w = g.iter().map(Vec::len).max().unwrap_or(0);
    for r in &mut g {
        r.resize(w, String::new());
    }
    Some(g)
}

/// Writes the text the tests read back.
#[cfg(test)]
mod writer {
    /// Write `field` for a delimited row: quoted (with quotes doubled) when it
    /// holds the delimiter, a quote or a line break, or when `edge_ws` and it
    /// starts or ends with whitespace.
    fn quote(field: &str, delim: char, edge_ws: bool) -> String {
        let special = field.contains([delim, '"', '\n', '\r']);
        if special || (edge_ws && field.trim() != field) {
            format!("\"{}\"", field.replace('"', "\"\""))
        } else {
            field.to_string()
        }
    }

    fn write(grid: &[Vec<String>], delim: char, edge_ws: bool) -> String {
        let mut out = String::new();
        for r in grid {
            let fields: Vec<String> = r.iter().map(|f| quote(f, delim, edge_ws)).collect();
            out.push_str(&fields.join(&delim.to_string()));
            out.push('\n');
        }
        out
    }

    /// The grid as TSV, as a spreadsheet copies it (a line break after each row).
    pub(super) fn to_tsv(grid: &[Vec<String>]) -> String {
        write(grid, '\t', false)
    }

    /// The grid as CSV (RFC 4180, with `\n` line breaks).
    pub(super) fn to_csv(grid: &[Vec<String>]) -> String {
        write(grid, ',', true)
    }
}

#[cfg(test)]
mod tests {
    use super::writer::{to_csv, to_tsv};
    use super::*;

    fn g(rows: &[&[&str]]) -> Grid {
        rows.iter()
            .map(|r| r.iter().map(|c| c.to_string()).collect())
            .collect()
    }

    #[test]
    fn spreadsheet_tsv_is_a_table() {
        // Excel: CRLF after every row, quoted cells with line breaks.
        let excel = "Name\tNote\r\nAda\t\"two\r\nlines\"\r\nBob\t\"say \"\"hi\"\"\"\r\n";
        assert_eq!(
            detect(excel, Mode::Paste),
            Some(g(&[
                &["Name", "Note"],
                &["Ada", "two\nlines"],
                &["Bob", "say \"hi\""]
            ]))
        );
        // Google Sheets: no final line break; a quoted tab.
        assert_eq!(
            detect("a\t\"b\tc\"\n1\t2", Mode::Paste),
            Some(g(&[&["a", "b\tc"], &["1", "2"]]))
        );
        // One row of tabs is a table too.
        assert_eq!(detect("x\ty\tz", Mode::Paste), Some(g(&[&["x", "y", "z"]])));
        // A field that only starts with a quote is read as written.
        assert_eq!(
            detect("5\" pipe\tx\n\"a\" b\ty", Mode::Paste),
            Some(g(&[&["5\" pipe", "x"], &["\"a\" b", "y"]]))
        );
        // Empty cells are kept; commas in TSV are text.
        assert_eq!(
            detect("a\t\tc\n1,000\t2\t", Mode::Paste),
            Some(g(&[&["a", "", "c"], &["1,000", "2", ""]]))
        );
    }

    #[test]
    fn csv_by_rfc_4180() {
        assert_eq!(
            detect("a,b,c\r\n1,\"x, y\",\"q\"\"uote\"\r\n", Mode::Paste),
            Some(g(&[&["a", "b", "c"], &["1", "x, y", "q\"uote"]]))
        );
        assert_eq!(
            detect("a,\"multi\nline\"\nb,c\n", Mode::Paste),
            Some(g(&[&["a", "multi\nline"], &["b", "c"]]))
        );
        // A stray quote or text after a closing quote: not CSV.
        assert_eq!(detect("a,b\"c\nd,e", Mode::Paste), None);
        assert_eq!(detect("a,\"b\"c\nd,e", Mode::Paste), None);
        assert_eq!(detect("a,\"open\nd,e", Mode::Paste), None);
        // Spreadsheet CSV with numbers is still a table.
        assert_eq!(
            detect("name,qty\napple,3\npear,1000", Mode::Paste),
            Some(g(&[&["name", "qty"], &["apple", "3"], &["pear", "1000"]]))
        );
        // Balanced brackets inside a field are data.
        assert_eq!(
            detect("f(x),y\n[1],{2}", Mode::Paste),
            Some(g(&[&["f(x)", "y"], &["[1]", "{2}"]]))
        );
    }

    #[test]
    fn csv_with_quoted_tabs_is_csv_not_tsv() {
        assert_eq!(
            detect("a,\"b\tc\"\n1,\"2\t3\"", Mode::Paste),
            Some(g(&[&["a", "b\tc"], &["1", "2\t3"]]))
        );
    }

    #[test]
    fn huge_text_that_is_no_table_is_refused_quickly() {
        let line = "The cat sat, then 1,000 people left (see below).\n";
        let prose = line.repeat(5_000_000 / line.len() + 1);
        assert!(prose.len() > 5_000_000);
        // Just under the cap: every rule still runs, and fails fast.
        let mut near = line.repeat(PASTE_MAX / line.len());
        near.push_str("a\tb\n");
        let started = std::time::Instant::now();
        for text in [&prose, &near] {
            assert_eq!(detect(text, Mode::Paste), None);
        }
        assert_eq!(cell_block(&prose), None);
        // Ragged rows refuse Convert at the second line.
        let ragged = format!("a,b\n{prose}");
        assert_eq!(detect(&ragged, Mode::Convert), None);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn prose_is_not_a_table() {
        for text in [
            "Hello, world.",
            "Hello, world.\nGoodbye, moon.",
            "One, two, three.\nFour, five, six.\n",
            "It cost 1,000 dollars\nand 2,000 more",
            "Population: 1,000\nArea: 2,500",
            "It reached 1,000,000\nand then 2,000,000",
            "foo(a,b)\nbar(c,d)",
            "let x = f(1,2);\nlet y = g(3,4);",
            "{a,b}\n[c,d]x",
            "a,b",                  // one row of CSV
            "a,b\nc",               // ragged
            "a,b\n\nc,d",           // a blank line between
            "\tindented\n\tcode\n", // indentation with tabs
            "no delimiters\nat all",
            "",
            "\n",
            "x",
        ] {
            assert_eq!(detect(text, Mode::Paste), None, "{text:?}");
        }
    }

    #[test]
    fn convert_is_lenient_about_spaces_and_one_row() {
        assert_eq!(
            detect("a, b, c\n1, 2, 3", Mode::Convert),
            Some(g(&[&["a", "b", "c"], &["1", "2", "3"]]))
        );
        assert_eq!(detect("a,b", Mode::Convert), Some(g(&[&["a", "b"]])));
        assert_eq!(
            detect("a,\" b \"", Mode::Convert),
            Some(g(&[&["a", " b "]]))
        );
        // Still not ragged rows, nor text with no delimiter.
        assert_eq!(detect("a,b\nc", Mode::Convert), None);
        assert_eq!(detect("plain text", Mode::Convert), None);
    }

    #[test]
    fn a_block_of_cells_for_a_table() {
        assert_eq!(cell_block("plain"), None);
        assert_eq!(cell_block("a, b"), None);
        // A spreadsheet's single cell ends in a line break.
        assert_eq!(cell_block("one\r\n"), Some(g(&[&["one"]])));
        // A column of lines, ragged TSV padded, CSV when clearly CSV.
        assert_eq!(cell_block("a\nb\n"), Some(g(&[&["a"], &["b"]])));
        assert_eq!(cell_block("a\tb\nc"), Some(g(&[&["a", "b"], &["c", ""]])));
        assert_eq!(cell_block("1,2\n3,4"), Some(g(&[&["1", "2"], &["3", "4"]])));
        assert_eq!(
            cell_block("Hi, you.\nBye, now."),
            Some(g(&[&["Hi, you."], &["Bye, now."]]))
        );
        // A trailing empty row of CSV is kept: the text is a column of
        // lines, not CSV with its last line break dropped twice.
        assert_eq!(
            cell_block("1,2\n3,4\n\n"),
            Some(g(&[&["1,2"], &["3,4"], &[""]]))
        );
        // One column from a spreadsheet: its quoted cells unquoted.
        assert_eq!(
            cell_block("\"two\r\nlines\"\r\nnext\r\n"),
            Some(g(&[&["two\nlines"], &["next"]]))
        );
        assert_eq!(
            cell_block("\"say \"\"hi\"\"\"\r\n"),
            Some(g(&[&["say \"hi\""]]))
        );
        // Prose lines that only look quoted stay as written.
        assert_eq!(
            cell_block("\"Hi,\" she said\n\"x\"\n"),
            Some(g(&[&["\"Hi,\" she said"], &["\"x\""]]))
        );
        assert_eq!(cell_block("\"x\"\n"), Some(g(&[&["\"x\""]])));
        // Over the cap: pasted as it is.
        assert_eq!(cell_block(&"a\tb\n".repeat(PASTE_MAX)), None);
    }

    #[test]
    fn writers_quote_what_needs_it() {
        let grid = g(&[&["a\tb", "say \"x\""], &["", "two\nlines"]]);
        assert_eq!(
            to_tsv(&grid),
            "\"a\tb\"\t\"say \"\"x\"\"\"\n\t\"two\nlines\"\n"
        );
        assert_eq!(to_csv(&g(&[&["a,b", " c"]])), "\"a,b\",\" c\"\n");
    }
}

#[cfg(test)]
mod props {
    use super::writer::{to_csv, to_tsv};
    use super::*;
    use proptest::prelude::*;

    fn cell() -> impl Strategy<Value = String> {
        prop::collection::vec(
            prop::sample::select(vec![
                "a", "Zed", "1", "000", " ", "\t", "\"", ",", "|", "\n", "é", "\\",
            ]),
            0..5,
        )
        .prop_map(|p| p.concat())
    }

    /// A rectangular grid of at least two columns.
    fn grid() -> impl Strategy<Value = Grid> {
        (2usize..5, 1usize..5)
            .prop_flat_map(|(w, h)| prop::collection::vec(prop::collection::vec(cell(), w), h))
    }

    fn sentence() -> impl Strategy<Value = String> {
        prop::collection::vec(
            prop::sample::select(vec![
                "the",
                "cat",
                "sat",
                "on",
                "a",
                "mat",
                "1,000",
                "people",
                "and",
                "but",
                "however,",
                "yes,",
                "e.g.",
                "(see",
                "below),",
                "\"quoted,\"",
                "Population:",
                "1,000,000",
                "f(1,2);",
                "foo(a,b)",
                "[x,y]",
            ]),
            1..12,
        )
        .prop_map(|w| format!("{} end.", w.join(" ")))
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(2000)
        ))]
        /// What a spreadsheet writes reads back as the same cells (line
        /// breaks in cells as `\n`).
        #[test]
        fn tsv_round_trips(g in grid(), crlf in any::<bool>()) {
            let want = g.clone();
            let mut text = to_tsv(&g);
            if crlf {
                text = text.replace('\n', "\r\n");
            }
            prop_assert_eq!(split(&text, TSV_CELLS).map(cells), Some(want.clone()));
            prop_assert_eq!(cell_block(&text), Some(want.clone()));
            if !empty_column(&split(&text, TSV_CELLS).unwrap_or_default()) {
                prop_assert_eq!(detect(&text, Mode::Paste), Some(want));
            }
        }

        #[test]
        fn csv_round_trips(g in grid()) {
            // A tab in a cell makes the text read as TSV first.
            let g: Grid = g.iter()
                .map(|r| r.iter().map(|c| c.replace('\t', " ")).collect())
                .collect();
            let text = to_csv(&g);
            let any = Rules { delim: b',', strict: true, rect: false, prose: false };
            prop_assert_eq!(split(&text, any).map(cells), Some(g.clone()));
            prop_assert_eq!(detect(&text, Mode::Convert), Some(g));
        }

        /// Sentences, with commas and numbers, one per line or run together,
        /// are never pasted as a table.
        #[test]
        fn prose_is_not_detected(lines in prop::collection::vec(sentence(), 1..6), sep in prop::sample::select(vec!["\n", "\r\n", " "])) {
            let text = lines.join(sep);
            prop_assert_eq!(detect(&text, Mode::Paste), None, "{:?}", text);
        }
    }
}
