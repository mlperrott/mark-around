//! Tabular text: TSV as spreadsheets put it on the clipboard, and CSV
//! (RFC 4180), read into a grid of cells for smart paste and the
//! CSV/TSV to Table command (PRD 4.4, 4.5).
//!
//! Detection is conservative: prose with commas must not become a table.
//! The rules, for text after its line breaks are normalized to `\n` and
//! one final line break is dropped:
//!
//! * At least two columns, and every row the same number of them.
//! * Text with a tab is read as TSV first. Excel, Numbers, LibreOffice and
//!   Google Sheets quote a cell holding a tab, a line break or a quote
//!   (`"a""b"`); a field that only looks quoted is read as written.
//! * Otherwise, CSV by RFC 4180, strictly: a quote inside an unquoted field,
//!   or text after a closing quote, means it is not CSV.
//! * For paste (`Mode::Paste`), CSV also needs two rows or more, no unquoted
//!   field may start or end with whitespace (prose puts a space after its
//!   commas), no field may look like the rest of a number with thousands
//!   separators (`1,000 people`), and no column may be empty in every row
//!   (text indented with a tab is not a table).
//! * For the command (`Mode::Convert`), the user has chosen the text: one
//!   row is enough, and spaces around unquoted CSV fields are trimmed.

/// Rows of cells, as raw text (not yet escaped for a GFM table).
pub type Grid = Vec<Vec<String>>;

/// Which rules `detect` applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Clipboard text pasted outside a table: strict.
    Paste,
    /// Text the user asked to convert (CSV/TSV to Table).
    Convert,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    text: String,
    quoted: bool,
}

/// `text` with every line break as `\n`, and one final line break dropped.
fn normalize(text: &str) -> String {
    let t = text.replace("\r\n", "\n").replace('\r', "\n");
    match t.strip_suffix('\n') {
        Some(s) => s.to_string(),
        None => t,
    }
}

/// Split normalized text into rows of fields on `delim`. Quoted fields may
/// hold the delimiter, line breaks and doubled quotes. `strict` (CSV)
/// refuses a stray quote; otherwise (TSV) a field that is not well quoted
/// is taken as written, up to the next delimiter.
fn split(text: &str, delim: char, strict: bool) -> Option<Vec<Vec<Field>>> {
    let chars: Vec<char> = text.chars().collect();
    let mut rows = vec![];
    let mut row = vec![];
    let mut i = 0;
    loop {
        // One field, starting at `i`.
        let mut field = None;
        if chars.get(i) == Some(&'"') {
            let mut s = String::new();
            let mut j = i + 1;
            let mut closed = None;
            while j < chars.len() {
                if chars[j] == '"' {
                    if chars.get(j + 1) == Some(&'"') {
                        s.push('"');
                        j += 2;
                        continue;
                    }
                    closed = Some(j + 1);
                    break;
                }
                s.push(chars[j]);
                j += 1;
            }
            match closed {
                Some(k) if k == chars.len() || chars[k] == delim || chars[k] == '\n' => {
                    field = Some(Field {
                        text: s,
                        quoted: true,
                    });
                    i = k;
                }
                _ if strict => return None,
                _ => {} // read as written below
            }
        }
        let field = match field {
            Some(f) => f,
            None => {
                let start = i;
                while i < chars.len() && chars[i] != delim && chars[i] != '\n' {
                    if strict && chars[i] == '"' {
                        return None;
                    }
                    i += 1;
                }
                Field {
                    text: chars[start..i].iter().collect(),
                    quoted: false,
                }
            }
        };
        row.push(field);
        match chars.get(i) {
            Some(&c) if c == delim => i += 1,
            Some('\n') => {
                rows.push(std::mem::take(&mut row));
                i += 1;
            }
            _ => {
                rows.push(row);
                return Some(rows);
            }
        }
    }
}

fn cells(rows: Vec<Vec<Field>>) -> Grid {
    rows.into_iter()
        .map(|r| r.into_iter().map(|f| f.text).collect())
        .collect()
}

/// Rows of equal width, at least two columns.
fn rectangular(rows: &[Vec<Field>]) -> bool {
    let w = rows.first().map_or(0, Vec::len);
    w >= 2 && rows.iter().all(|r| r.len() == w)
}

/// Some column is empty in every row.
fn empty_column(rows: &[Vec<Field>]) -> bool {
    let w = rows.first().map_or(0, Vec::len);
    (0..w).any(|c| rows.iter().all(|r| r[c].text.trim().is_empty()))
}

/// `b` reads as the tail of a number with thousands separators after `a`:
/// `a` ends in a digit and `b` is three digits, then something that is not
/// a digit (`1,000 people`). A field that is only three digits is data.
fn thousands(a: &Field, b: &Field) -> bool {
    if a.quoted || b.quoted || !a.text.ends_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    let digits = b.text.chars().take_while(char::is_ascii_digit).count();
    digits == 3 && b.text.len() > 3
}

fn tsv(text: &str, mode: Mode) -> Option<Grid> {
    let rows = split(text, '\t', false)?;
    if !rectangular(&rows) || (mode == Mode::Paste && empty_column(&rows)) {
        return None;
    }
    Some(cells(rows))
}

fn csv(text: &str, mode: Mode) -> Option<Grid> {
    let mut rows = split(text, ',', true)?;
    if !rectangular(&rows) {
        return None;
    }
    match mode {
        Mode::Paste => {
            let spaced = |f: &Field| !f.quoted && f.text.trim() != f.text;
            let numeric = |r: &Vec<Field>| r.windows(2).any(|p| thousands(&p[0], &p[1]));
            if rows.len() < 2
                || rows.iter().flatten().any(spaced)
                || rows.iter().any(numeric)
                || empty_column(&rows)
            {
                return None;
            }
        }
        Mode::Convert => {
            for f in rows.iter_mut().flatten().filter(|f| !f.quoted) {
                f.text = f.text.trim().to_string();
            }
        }
    }
    Some(cells(rows))
}

/// `text` as a table, when it is TSV or CSV under `mode`'s rules (see the
/// module docs). Rows are all the same width, at least two columns.
pub fn detect(text: &str, mode: Mode) -> Option<Grid> {
    let t = normalize(text);
    if t.is_empty() {
        return None;
    }
    if t.contains('\t') {
        if let Some(g) = tsv(&t, mode) {
            return Some(g);
        }
    }
    csv(&t, mode)
}

/// Text pasted into a table cell, as a block of cells to fill
/// spreadsheet-style: Some when it holds a tab or a line break (after one
/// final line break is dropped), read as TSV, or as CSV when that is what
/// it clearly is (`detect`'s paste rules), or else as one column of lines.
/// Short rows are padded with empty cells. None for text that belongs in
/// one cell.
pub fn cell_block(text: &str) -> Option<Grid> {
    let t = normalize(text);
    let mut g = if t.contains('\t') {
        cells(split(&t, '\t', false)?)
    } else if t.contains('\n') {
        detect(&t, Mode::Paste)
            .unwrap_or_else(|| t.split('\n').map(|l| vec![l.to_string()]).collect())
    } else {
        // One cell; a dropped final line break (a spreadsheet's single
        // cell) still makes it a block of one.
        return (t.len() < text.len()).then(|| vec![vec![t]]);
    };
    let w = g.iter().map(Vec::len).max().unwrap_or(0);
    for r in &mut g {
        r.resize(w, String::new());
    }
    Some(g)
}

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
pub fn to_tsv(grid: &[Vec<String>]) -> String {
    write(grid, '\t', false)
}

/// The grid as CSV (RFC 4180, with `\n` line breaks).
pub fn to_csv(grid: &[Vec<String>]) -> String {
    write(grid, ',', true)
}

#[cfg(test)]
mod tests {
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
    }

    #[test]
    fn prose_is_not_a_table() {
        for text in [
            "Hello, world.",
            "Hello, world.\nGoodbye, moon.",
            "One, two, three.\nFour, five, six.\n",
            "It cost 1,000 dollars\nand 2,000 more",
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
            prop_assert_eq!(split(&normalize(&text), '\t', false).map(cells), Some(want.clone()));
            prop_assert_eq!(cell_block(&text), Some(want.clone()));
            if !empty_column(&split(&normalize(&text), '\t', false).unwrap_or_default()) {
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
            prop_assert_eq!(split(&normalize(&text), ',', true).map(cells), Some(g.clone()));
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
