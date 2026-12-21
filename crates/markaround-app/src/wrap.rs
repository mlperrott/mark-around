//! Soft wrapping: a line of text cut into rows to fit the text column.
//!
//! A line is shaped once, unwrapped, as before; `break_points` chooses where
//! its rows start from the glyph positions, and the shaped line is cut
//! there (`ShapedLine::cursor`), so each row is a `ShapedLine` of its own
//! and every x lookup works on it unchanged. Wrapping is visual only: no
//! byte of the Document changes (ADR-0002).
//!
//! Rows break after whitespace, which stays at the end of its row; a word
//! wider than the column is broken between characters. Rows after the first
//! of a list item start under its text, past the marker (`hang_at`).
//!
//! A display offset at a row boundary belongs to the next row: a caret
//! there is drawn at that row's start. Placing a caret by x on a row that
//! is not the last stops before the row's last character (its trailing
//! space), so a click past a row's end stays on that row.
//!
//! `LineLens` keeps every line's byte length, for estimating the rows of
//! lines that have not been shaped (`Geometry`).

use gpui_kit::{px, Pixels, ShapedLine};
use markaround_text::Buffer;
use unicode_segmentation::UnicodeSegmentation;

/// Where rows after the first start, in display offsets: break before a
/// glyph whose right edge would pass the row's width. `glyphs` are
/// (display offset, x) in display order; `total` is the line's width.
/// The first row is `first` wide, the rest `rest`. Empty when the line
/// fits, or when its glyphs are not in byte order (bidirectional text is
/// left unwrapped).
///
/// Rows only start at extended grapheme cluster boundaries: glyphs inside
/// one cluster (a base and its combining marks, an emoji ZWJ sequence)
/// stay together however the shaper numbers them. The first row never
/// breaks at or before `lead`, where its text starts (past indentation or
/// a list marker), so no row holds only those: it keeps at least one
/// cluster of text, overflowing when the column is narrower than that.
pub(crate) fn break_points(
    text: &str,
    glyphs: &[(usize, f32)],
    total: f32,
    first: f32,
    rest: f32,
    lead: usize,
) -> Vec<usize> {
    let mut out = vec![];
    if total <= first || glyphs.windows(2).any(|w| w[0].0 > w[1].0) {
        return out;
    }
    // One entry per place a row may start: the first glyph of each run of
    // glyphs that starts on a grapheme boundary.
    let bounds: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).collect();
    let mut clusters: Vec<(usize, f32)> = Vec::with_capacity(glyphs.len());
    for &g in glyphs {
        if clusters.last().is_none_or(|c| c.0 != g.0) && bounds.binary_search(&g.0).is_ok() {
            clusters.push(g);
        }
    }
    let glyphs = clusters.as_slice();
    let space = |i: usize| {
        text.get(i..)
            .and_then(|s| s.chars().next())
            .is_some_and(char::is_whitespace)
    };
    let space_before = |i: usize| {
        text.get(..i)
            .and_then(|s| s.chars().next_back())
            .is_some_and(char::is_whitespace)
    };
    let (mut start, mut x0, mut limit) = (0usize, 0f32, first);
    // The last place this row may break: after whitespace, before a word.
    let mut opening: Option<usize> = None;
    let mut k = 0;
    while let Some(&(i, _)) = glyphs.get(k) {
        if i > start && (start > 0 || i > lead) && space_before(i) && !space(i) {
            opening = Some(k);
        }
        let right = glyphs.get(k + 1).map_or(total, |g| g.1);
        // Whitespace may hang past the edge; the first glyph of a row
        // always stays on it, and so does the first row's lead with the
        // first cluster of its text.
        if right - x0 <= limit || i <= start || space(i) || (start == 0 && i <= lead) {
            k += 1;
            continue;
        }
        // Break at the opening when the word gains room on the next row;
        // else here, inside the word. Either way the row from the break is
        // scanned again against its own width.
        let at = opening
            .filter(|&o| glyphs[o].1 - x0 > limit - rest)
            .unwrap_or(k);
        out.push(glyphs[at].0);
        (start, x0, limit) = (glyphs[at].0, glyphs[at].1, rest);
        opening = None;
        k = at;
    }
    out
}

/// Where the last extended grapheme cluster of `text` starts: a caret
/// backed up from the end by one character as the user sees it.
fn last_grapheme(text: &str) -> usize {
    text.grapheme_indices(true)
        .next_back()
        .map_or(0, |(i, _)| i)
}

/// The bytes of leading spaces and tabs in `text`.
pub(crate) fn indent(text: &str) -> usize {
    text.len() - text.trim_start_matches([' ', '\t']).len()
}

/// A line's text as drawn: its rows. Offsets are display offsets
/// (`LineView::display`); x is from the left of the line's text.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rows {
    /// The display offset each row starts at; the first is 0.
    starts: Vec<usize>,
    rows: Vec<ShapedLine>,
    /// Where rows after the first start: under a list item's text.
    hang: Pixels,
    /// The line's display length.
    len: usize,
}

impl Rows {
    /// One row: a line that is not wrapped.
    pub(crate) fn single(shaped: ShapedLine) -> Self {
        let len = shaped.len();
        Self {
            starts: vec![0],
            rows: vec![shaped],
            hang: px(0.),
            len,
        }
    }

    /// `shaped` cut into rows `wrap` wide. Rows after the first start at
    /// the x of display offset `hang_at` (a list item's text), when that is
    /// well inside the column.
    pub(crate) fn wrap(shaped: ShapedLine, wrap: Pixels, hang_at: usize) -> Self {
        if shaped.width <= wrap || shaped.len() != shaped.text.len() {
            return Self::single(shaped);
        }
        let mut hang = shaped.x_for_index(hang_at.min(shaped.len()));
        if hang > wrap / 2. {
            hang = px(0.);
        }
        let glyphs: Vec<(usize, f32)> = shaped
            .runs
            .iter()
            .flat_map(|r| r.glyphs.iter().map(|g| (g.index, f32::from(g.position.x))))
            .collect();
        let breaks = break_points(
            &shaped.text,
            &glyphs,
            f32::from(shaped.width),
            f32::from(wrap),
            f32::from(wrap - hang),
            hang_at.max(indent(&shaped.text)),
        );
        if breaks.is_empty() {
            return Self::single(shaped);
        }
        let len = shaped.len();
        let mut cursor = shaped.cursor();
        let mut rows = Vec::with_capacity(breaks.len() + 1);
        let mut starts = Vec::with_capacity(breaks.len() + 1);
        starts.push(0);
        for &b in &breaks {
            rows.push(cursor.take_until(b));
            starts.push(b);
        }
        rows.push(cursor.take_until(len));
        Self {
            starts,
            rows,
            hang,
            len,
        }
    }

    /// Text of several lines (a table cell's, broken by `<br>`): each
    /// piece, already cut into rows, with where it starts in the whole
    /// text, `len` long. What stands between two pieces belongs to the
    /// row before it, but is not drawn: a caret at that row's end is
    /// before it.
    pub(crate) fn join(pieces: Vec<(usize, Self)>, len: usize) -> Self {
        let mut out = Self {
            len,
            ..Self::default()
        };
        for (at, p) in pieces {
            out.starts.extend(p.starts.iter().map(|s| at + s));
            out.rows.extend(p.rows);
        }
        out
    }

    pub(crate) fn count(&self) -> usize {
        self.rows.len()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (usize, Pixels, &ShapedLine)> + '_ {
        self.rows
            .iter()
            .enumerate()
            .map(|(i, r)| (i, self.row_x(i), r))
    }

    /// Where row `row` starts, from the left of the line's text.
    pub(crate) fn row_x(&self, row: usize) -> Pixels {
        if row == 0 {
            px(0.)
        } else {
            self.hang
        }
    }

    /// Row `row`'s display range; the last ends at the line's end.
    pub(crate) fn range(&self, row: usize) -> std::ops::Range<usize> {
        let start = self.starts.get(row).copied().unwrap_or(self.len);
        let end = self.starts.get(row + 1).copied().unwrap_or(self.len);
        start..end
    }

    /// The row display offset `d` is drawn on: at a boundary, the later.
    pub(crate) fn row_of(&self, d: usize) -> usize {
        self.starts.partition_point(|&s| s <= d).saturating_sub(1)
    }

    /// The (row, x) of display offset `d`.
    pub(crate) fn position(&self, d: usize) -> (usize, Pixels) {
        let row = self.row_of(d);
        let r = self.range(row);
        let x = self.rows[row].x_for_index(d.clamp(r.start, r.end) - r.start);
        (row, self.row_x(row) + x)
    }

    /// The row, x on it and row's text of the glyph drawn for the character
    /// at display offset `d`, wherever in a row of mixed directions it is.
    pub(crate) fn glyph_at(&self, d: usize) -> Option<(usize, Pixels, &ShapedLine)> {
        let row = self.row_of(d);
        let shaped = self.rows.get(row)?;
        let i = d.checked_sub(self.range(row).start)?;
        let mut glyphs = shaped.runs.iter().flat_map(|r| &r.glyphs);
        let x = glyphs.find(|g| g.index == i)?.position.x;
        Some((row, self.row_x(row) + x, shaped))
    }

    /// The widest row's right edge.
    pub(crate) fn width(&self) -> Pixels {
        self.iter()
            .map(|(_, x, r)| x + r.width)
            .fold(px(0.), Pixels::max)
    }

    /// The display offset nearest `x` on `row`, for a caret. On a row that
    /// is not the last, never its end, which is drawn on the next row.
    pub(crate) fn closest_index(&self, row: usize, x: Pixels) -> usize {
        let row = row.min(self.count() - 1);
        let r = self.range(row);
        let i = r.start + self.rows[row].closest_index_for_x(x - self.row_x(row));
        if row + 1 < self.count() && i >= r.end {
            return self.last_char(row);
        }
        i.min(r.end)
    }

    /// The display offset of the character drawn at `x` on `row`.
    pub(crate) fn index_for_x(&self, row: usize, x: Pixels) -> Option<usize> {
        let shaped = self.rows.get(row)?;
        let start = self.range(row).start;
        shaped.index_for_x(x - self.row_x(row)).map(|i| start + i)
    }

    /// Where a caret goes for the end of `row`: the line's end on the last
    /// row, else before the row's last character (the space it broke at),
    /// which keeps it on the row.
    pub(crate) fn row_end(&self, row: usize) -> usize {
        if row + 1 >= self.count() {
            self.len
        } else {
            self.last_char(row)
        }
    }

    /// Where a caret goes for the end of `row`, not the last.
    fn last_char(&self, row: usize) -> usize {
        let r = self.range(row);
        let text = self.rows[row].text.len();
        if text < r.len() {
            // The row ends at a line break, not where it wrapped.
            return r.start + text;
        }
        r.start + last_grapheme(&self.rows[row].text)
    }
}

impl Rows {
    /// The parts of rows display range `a..b` covers, for a selection or a
    /// composition: (row, left x, right x). A range running on past a
    /// row's end covers it to the row's end.
    pub(crate) fn spans(&self, a: usize, b: usize) -> Vec<(usize, Pixels, Pixels)> {
        let mut out = vec![];
        for r in 0..self.count() {
            let range = self.range(r);
            let last = r + 1 == self.count();
            if (r > 0 && b <= range.start) || (!last && a >= range.end) || a > range.end {
                continue;
            }
            let x = |d: usize| {
                self.row_x(r)
                    + self.rows[r].x_for_index(d.clamp(range.start, range.end) - range.start)
            };
            let x1 = if b > range.end && !last {
                self.row_x(r) + self.rows[r].width
            } else {
                x(b.min(range.end))
            };
            out.push((r, x(a.max(range.start)), x1));
        }
        out
    }
}

/// The widest a table column is kept for its longest word's sake; longer
/// words (a URL) break.
const WORD_MAX: f32 = 160.0;

/// The narrowest a cell's line of `text` can be drawn: its longest word,
/// `WORD_MAX` at most, as longer ones break. All of it (`total`) when its
/// `glyphs` (byte index, x) are out of text order (right-to-left text),
/// which `break_points` never wraps.
pub(crate) fn least_width(text: &str, glyphs: Vec<(usize, f32)>, total: f32) -> f32 {
    if !glyphs.is_sorted_by_key(|g| g.0) {
        return total;
    }
    let x_at = |i: usize| {
        let g = glyphs.get(glyphs.partition_point(|g| g.0 < i));
        g.map_or(total, |g| g.1)
    };
    let (mut at, mut word) = (0, 0f32);
    for w in text.split_inclusive(char::is_whitespace) {
        word = word.max(x_at(at + w.trim_end().len()) - x_at(at));
        at += w.len();
    }
    word.min(WORD_MAX)
}

/// How wide each column of a table is drawn, `pad` included, to fit in
/// `avail`. `cols` gives each column's widest line and the least it wraps to
/// (`least_width`), less `pad`. A table that fits keeps its natural widths. Otherwise columns no
/// wider than an even share keep theirs, and the others give way in
/// proportion to what they hold, down to that least. A table too wide even so is as wide as those minimums: it
/// scrolls.
pub(crate) fn fit_columns(cols: &[(f32, f32)], pad: f32, avail: f32) -> Vec<f32> {
    let natural: Vec<f32> = cols.iter().map(|c| c.0 + pad).collect();
    if natural.iter().sum::<f32>() <= avail {
        return natural;
    }
    let least: Vec<f32> = cols.iter().map(|c| c.1.min(c.0) + pad).collect();
    let share = avail / cols.len() as f32;
    // First with the narrow columns kept whole; if that leaves the others
    // too little, with every column giving way.
    for keep in [share, 0.0] {
        let kept = |i: usize| natural[i] <= keep;
        let low = |i: usize| if kept(i) { natural[i] } else { least[i] };
        let (mut lows, mut give) = (0.0, 0.0);
        for (i, w) in natural.iter().enumerate() {
            lows += low(i);
            give += w - low(i);
        }
        if lows <= avail && give > 0.0 {
            let k = (avail - lows) / give;
            return natural
                .iter()
                .enumerate()
                .map(|(i, w)| low(i) + ((w - low(i)) * k).floor())
                .collect();
        }
    }
    least
}

/// Prose's readable measure in Live Preview and Reading Mode: about 80
/// characters of the prose font.
pub(crate) const MEASURE: f32 = 640.0;

/// A view's text column: where its text starts, from the canvas's left
/// edge, and how wide it is (the wrap width).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Column {
    pub left: f32,
    pub width: f32,
}

impl Default for Column {
    fn default() -> Self {
        Self {
            left: crate::PAD,
            width: 600.0,
        }
    }
}

impl Column {
    /// The column of a canvas `canvas_w` wide. Rendered views keep prose to
    /// the readable measure, centred; Source Mode uses the whole width.
    pub(crate) fn for_canvas(canvas_w: f32, rendered: bool) -> Self {
        let full = (canvas_w - 2.0 * crate::PAD).max(0.0);
        if rendered && full > MEASURE {
            Self {
                left: crate::PAD + ((full - MEASURE) / 2.0).floor(),
                width: MEASURE,
            }
        } else {
            Self {
                left: crate::PAD,
                width: full,
            }
        }
    }
}

/// Where a list item's text starts in display text `text`: past leading
/// spaces, a marker (bullet, `-`, `*`, `+`, `1.`, `1)` or a rendered task
/// checkbox), the spaces after it, and a task checkbox (`[ ]`, `[x]`,
/// `[X]` or rendered) followed by a space. 0 for a line that is not a list
/// item. Only ASCII spaces and tabs count as spaces here: the rendered
/// checkbox is itself a space character.
pub(crate) fn hang_at(text: &str) -> usize {
    use crate::preview::CHECKBOX_TEXT;
    let after_spaces = |i: usize| i + text.get(i..).map_or(0, indent);
    let i = after_spaces(0);
    let rest = text.get(i..).unwrap_or("");
    let marker = if rest.starts_with(CHECKBOX_TEXT) {
        CHECKBOX_TEXT.len()
    } else if let Some(c) = rest
        .chars()
        .next()
        .filter(|c| matches!(c, '•' | '-' | '*' | '+'))
    {
        c.len_utf8()
    } else {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        match rest.as_bytes().get(digits) {
            Some(b'.' | b')') if digits > 0 && digits < 10 => digits + 1,
            _ => return 0,
        }
    };
    let j = after_spaces(i + marker);
    if j == i + marker {
        // A marker is followed by a space (`-x` is no list item).
        return 0;
    }
    if rest.starts_with(CHECKBOX_TEXT) {
        return j;
    }
    let rest = text.get(j..).unwrap_or("");
    let check = [CHECKBOX_TEXT, "[ ]", "[x]", "[X]"]
        .iter()
        .find(|c| rest.starts_with(**c))
        .map_or(0, |c| c.len());
    match after_spaces(j + check) {
        k if check > 0 && k > j + check => k,
        _ => j,
    }
}

/// Every line's byte length (terminator included), kept current through
/// edits, for estimating rows of lines not yet shaped.
#[derive(Debug, Default)]
pub(crate) struct LineLens {
    lens: Vec<u32>,
    /// Bumped whenever lines come or go, several change at once or all are
    /// read again, not when one line's length changes: what the estimated geometry is keyed by.
    revision: u64,
    stale: bool,
}

impl LineLens {
    /// The lengths, read again if they may not match `buffer`.
    pub(crate) fn get(&mut self, buffer: &Buffer) -> &[u32] {
        if self.stale || self.lens.len() != buffer.len_lines() {
            self.lens = buffer
                .line_lens(0..buffer.len_lines())
                .map(|n| n as u32)
                .collect();
            self.stale = false;
            self.revision += 1;
        }
        &self.lens
    }

    pub(crate) fn revision(&mut self, buffer: &Buffer) -> u64 {
        self.get(buffer);
        self.revision
    }

    /// Everything must be read again (a new Buffer, edits far apart).
    pub(crate) fn invalidate(&mut self) {
        self.stale = true;
    }

    /// `buffer` just had `removed` at `start` replaced by `inserted` bytes.
    /// Only the lines the edit touched (and their neighbours, for a split
    /// `\r\n`) are read again; any doubt reads everything.
    pub(crate) fn edited(&mut self, buffer: &Buffer, start: usize, removed: &str, inserted: usize) {
        if self.stale || self.lens.is_empty() {
            self.stale = true;
            return;
        }
        let breaks = |s: &str| {
            let b = s.as_bytes();
            (0..b.len())
                .filter(|&i| b[i] == b'\n' || (b[i] == b'\r' && b.get(i + 1) != Some(&b'\n')))
                .count()
        };
        let added = buffer.slice(start..start + inserted).map(|s| breaks(&s));
        let (Some(added), first) = (added, buffer.line_of(start)) else {
            self.stale = true;
            return;
        };
        let gone = breaks(removed);
        // Old lines `first..=first + gone` are now `first..=first + added`;
        // one more line on each side is read again too. The lines after
        // must then be as many as before, or the count was wrong.
        let (n_old, n_new) = (self.lens.len(), buffer.len_lines());
        let from = first.saturating_sub(1);
        let old_to = (first + gone + 2).min(n_old);
        let new_to = (first + added + 2).min(n_new);
        if from > old_to || from > new_to || n_old - old_to != n_new - new_to {
            self.stale = true;
            return;
        }
        let fresh: Vec<u32> = buffer.line_lens(from..new_to).map(|n| n as u32).collect();
        self.lens.splice(from..old_to, fresh);
        // Lines came or went, or several changed at once: some may be off
        // screen, where only a new estimate corrects them.
        if n_old != n_new || gone > 0 || added > 0 {
            self.revision += 1;
        }
    }

    /// The lengths as kept, without reading anything (for tests).
    #[cfg(test)]
    pub(crate) fn kept(&self) -> &[u32] {
        &self.lens
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_fit_the_text_column() {
        let sum = |w: &[f32]| w.iter().sum::<f32>();
        // It fits: natural widths.
        assert_eq!(
            fit_columns(&[(50., 20.), (80., 40.)], 16., 640.),
            [66., 96.]
        );
        // A narrow column keeps its width; the long one takes the rest.
        let w = fit_columns(&[(50., 20.), (3000., 60.)], 16., 640.);
        assert_eq!(w[0], 66.);
        assert!(sum(&w) <= 640. && sum(&w) > 638., "{w:?}");
        // Two long ones share by what they hold.
        let w = fit_columns(&[(1000., 60.), (3000., 60.)], 16., 640.);
        assert!(sum(&w) <= 640. && sum(&w) > 637., "{w:?}");
        assert!(w[1] > 1.8 * w[0] && w[0] >= 76., "{w:?}");
        // A URL does not hold its column wide.
        let w = fit_columns(&[(2000., WORD_MAX), (300., 50.), (300., 50.)], 16., 640.);
        assert!(sum(&w) <= 640., "{w:?}");
        // Too many columns: each as wide as its longest word, and no less.
        let w = fit_columns(&[(300., 90.); 12], 16., 640.);
        assert_eq!(w, [106.; 12]);
        assert!(fit_columns(&[], 16., 640.).is_empty());
    }

    #[test]
    fn text_that_cannot_wrap_keeps_its_width() {
        let (g, total) = mono("aa bbbb c", 10.);
        assert_eq!(least_width("aa bbbb c", g, total), 40.);
        let url = "x".repeat(50);
        let (g, total) = mono(&url, 10.);
        assert_eq!(least_width(&url, g, total), WORD_MAX);
        // Right to left: the last character is drawn first.
        let text = "ab ".repeat(300);
        let (mut g, total) = mono(&text, 1.);
        let n = g.len();
        for (i, g) in g.iter_mut().enumerate() {
            g.0 = n - 1 - i;
        }
        let least = least_width(&text, g, total);
        assert_eq!(least, total);
        // Its column is not shrunk under it: the table scrolls.
        let w = fit_columns(&[(total, least), (300., 50.)], 16., 640.);
        assert_eq!(w[0], total + 16.);
    }

    /// Monospace glyphs, `w` wide.
    fn mono(text: &str, w: f32) -> (Vec<(usize, f32)>, f32) {
        let g: Vec<_> = text
            .char_indices()
            .enumerate()
            .map(|(k, (i, _))| (i, k as f32 * w))
            .collect();
        let total = g.len() as f32 * w;
        (g, total)
    }

    fn rows_of(text: &str, cols: usize) -> Vec<&str> {
        let (g, total) = mono(text, 1.0);
        let b = break_points(text, &g, total, cols as f32, cols as f32, 0);
        let mut out = vec![];
        let mut at = 0;
        for x in b.into_iter().chain([text.len()]) {
            out.push(text.get(at..x).expect("a char boundary"));
            at = x;
        }
        out
    }

    #[test]
    fn breaks_after_spaces_and_keeps_words_whole() {
        assert_eq!(rows_of("one two three", 20), vec!["one two three"]);
        assert_eq!(rows_of("one two three", 9), vec!["one two ", "three"]);
        assert_eq!(rows_of("one two three", 7), vec!["one two ", "three"]);
        assert_eq!(rows_of("one two three", 6), vec!["one ", "two ", "three"]);
        // Spaces hang past the edge rather than start a row.
        assert_eq!(rows_of("one   two", 4), vec!["one   ", "two"]);
    }

    #[test]
    fn a_word_wider_than_the_column_breaks_between_characters() {
        assert_eq!(rows_of("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(rows_of("a abcdefghij", 4), vec!["a ", "abcd", "efgh", "ij"]);
        // Narrower than one character: one per row, never none.
        assert_eq!(rows_of("abc", 0), vec!["a", "b", "c"]);
    }

    #[test]
    fn rows_after_the_first_may_be_narrower() {
        let text = "aa bb cc dd";
        let (g, total) = mono(text, 1.0);
        let b = break_points(text, &g, total, 6.0, 3.0, 0);
        assert_eq!(b, vec![6, 9]);
    }

    #[test]
    fn a_cluster_of_glyphs_wraps_as_one() {
        // "e" with a combining acute (two glyphs at one offset) in each word.
        let text = "e\u{301}e e\u{301}e e\u{301}e";
        let mut g = vec![];
        let mut x = 0.0;
        for (i, c) in text.char_indices() {
            let at = if c == '\u{301}' { i - 1 } else { i };
            g.push((at, x));
            if c != '\u{301}' {
                x += 1.0;
            }
        }
        let b = break_points(text, &g, x, 4.0, 4.0, 0);
        assert_eq!(
            b,
            vec![text.find(" e").unwrap() + 1, text.rfind(" e").unwrap() + 1]
        );
        // Glyphs out of byte order (right-to-left text) are left whole.
        let rtl = [(3, 0.0), (2, 1.0), (1, 2.0), (0, 3.0)];
        assert!(break_points("abcd", &rtl, 4.0, 2.0, 2.0, 0).is_empty());
    }

    /// Rows of `text`, one unit per char, `first` then `rest` wide.
    fn rows_with(text: &str, first: f32, rest: f32, lead: usize) -> Vec<&str> {
        let (g, total) = mono(text, 1.0);
        let mut out = vec![];
        let mut at = 0;
        for x in break_points(text, &g, total, first, rest, lead)
            .into_iter()
            .chain([text.len()])
        {
            out.push(text.get(at..x).expect("a char boundary"));
            at = x;
        }
        out
    }

    #[test]
    fn a_grapheme_cluster_stays_whole_when_each_char_has_a_glyph() {
        // As CoreText numbers them: every char its own glyph and offset.
        for text in [
            "e\u{301}e\u{301}e\u{301}e\u{301}e\u{301}",
            "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{1F468}\u{200D}\u{1F469}",
            "\u{2764}\u{FE0F}\u{2764}\u{FE0F}\u{2764}\u{FE0F}",
        ] {
            let bounds: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).collect();
            for cols in 0..6 {
                let (g, total) = mono(text, 1.0);
                for b in break_points(text, &g, total, cols as f32, cols as f32, 0) {
                    assert!(bounds.contains(&b), "{text:?} broke at {b} ({cols} cols)");
                }
            }
        }
        // A caret backed up from a row's end steps over the whole cluster.
        assert_eq!(last_grapheme("ae\u{301}"), 1);
        assert_eq!(last_grapheme("a\u{2764}\u{FE0F}"), 1);
        assert_eq!(last_grapheme("ab "), 2);
        assert_eq!(last_grapheme(""), 0);
    }

    #[test]
    fn narrower_rows_are_scanned_again_from_their_start() {
        // The word gains nothing by moving down: broken here instead.
        assert_eq!(
            rows_with("a bbbbbbbbb", 10.0, 3.0, 0),
            vec!["a bbbbbbbb", "b"]
        );
        assert_eq!(
            rows_with("a bbbbbbbbbb", 10.0, 6.0, 0),
            vec!["a bbbbbbbb", "bb"]
        );
        // A word moved to a narrower row is broken to that row's width.
        assert_eq!(
            rows_with("aaaaa bbbbbbbbbb", 8.0, 4.0, 0),
            vec!["aaaaa ", "bbbb", "bbbb", "bb"]
        );
        for r in rows_with("- [x]abcdefghijklm", 6.0, 3.0, 2).iter().skip(1) {
            assert!(r.chars().count() <= 3, "{r:?} is wider than its row");
        }
    }

    #[test]
    fn the_first_row_never_holds_only_indentation_or_a_marker() {
        // Source Mode: indentation, no hang.
        let rows = rows_with("    verylongidentifier", 10.0, 10.0, 4);
        assert_eq!(rows[0], "    verylo");
        // A list item hanging under its text.
        let text = "\u{2022} superlongword";
        let lead = hang_at(text);
        let rows = rows_with(text, 8.0, 6.0, lead);
        assert_eq!(rows[0], "\u{2022} superl");
        assert!(rows.iter().skip(1).all(|r| r.chars().count() <= 6));
        // Narrower than the marker and its first letter: the row overflows
        // rather than hold the marker alone.
        assert_eq!(rows_with("- text", 2.0, 2.0, 2), vec!["- t", "ex", "t"]);
        assert_eq!(rows_with("- text", 0.0, 0.0, 2), vec!["- t", "e", "x", "t"]);
        assert_eq!(rows_with("    code", 3.0, 3.0, 4)[0], "    c");
        // Nothing past the lead: nothing to break.
        assert_eq!(rows_with("-   ", 1.0, 1.0, 4), vec!["-   "]);
    }

    proptest::proptest! {
        /// Every row fits its width, but for its trailing whitespace, a
        /// lone cluster, or a first row of the lead and one cluster past
        /// it; rows start on grapheme boundaries, in order, the first row
        /// past the lead.
        #[test]
        fn rows_fit_their_width(
            text in "[a b\u{301}\u{200D}\u{1F600}]{0,40}",
            first in 0usize..12,
            hang in 0usize..6,
            lead_at in 0usize..8,
        ) {
            let rest = first.saturating_sub(hang);
            let (g, total) = mono(&text, 1.0);
            let bounds: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).collect();
            let lead = bounds.get(lead_at).copied().unwrap_or(text.len());
            // Where the first cluster past the lead ends.
            let past_lead = bounds.iter().copied().find(|&b| b > lead).unwrap_or(text.len());
            let breaks = break_points(&text, &g, total, first as f32, rest as f32, lead);
            if let Some(&b) = breaks.first() {
                proptest::prop_assert!(b > lead, "{text:?} broke at {b}, inside the lead {lead}");
            }
            let mut at = 0;
            for (n, end) in breaks.iter().copied().chain([text.len()]).enumerate() {
                proptest::prop_assert!(end > at || (n == 0 && breaks.is_empty()));
                proptest::prop_assert!(bounds.contains(&end) || end == text.len());
                let row = text.get(at..end).unwrap_or_default();
                // Trailing clusters that start with whitespace may hang.
                let mut body = row;
                while let Some((i, g)) = body.grapheme_indices(true).next_back() {
                    if !g.starts_with(char::is_whitespace) {
                        break;
                    }
                    body = body.get(..i).unwrap_or_default();
                }
                let width = if n == 0 { first } else { rest };
                proptest::prop_assert!(
                    body.chars().count() <= width
                        || body.graphemes(true).count() == 1
                        || (n == 0 && body.len() <= past_lead),
                    "row {n} {row:?} of {text:?} is wider than {width}"
                );
                at = end;
            }
        }
    }

    #[test]
    fn multibyte_text_breaks_on_char_boundaries() {
        let text = "ééé ééé";
        for (i, r) in rows_of(text, 4).iter().enumerate() {
            assert!(!r.is_empty(), "row {i}");
        }
        assert_eq!(rows_of(text, 4), vec!["ééé ", "ééé"]);
    }

    #[test]
    fn list_items_hang_under_their_text() {
        assert_eq!(hang_at("plain text"), 0);
        assert_eq!(hang_at("\u{2022} item"), "\u{2022} ".len());
        assert_eq!(hang_at("  - item"), 4);
        assert_eq!(hang_at("12. item"), 4);
        assert_eq!(hang_at("- [ ] task"), 6);
        assert_eq!(
            hang_at(&format!("\u{2022} {} task", crate::preview::CHECKBOX_TEXT)),
            "\u{2022} ".len() + crate::preview::CHECKBOX_TEXT.len() + 1
        );
        assert_eq!(hang_at("-x"), 0);
        // A rendered task item: the checkbox is the marker.
        let check = crate::preview::CHECKBOX_TEXT.len();
        assert_eq!(
            hang_at(&format!("{} todo", crate::preview::CHECKBOX_TEXT)),
            check + 1
        );
        assert_eq!(hang_at(crate::preview::CHECKBOX_TEXT), 0);
        // A checkbox needs a space after it.
        assert_eq!(hang_at("- [x]abc"), 2);
        assert_eq!(hang_at("- [x] abc"), 6);
        assert_eq!(hang_at("\t- item"), 3);
        assert_eq!(hang_at("2024 was"), 0);
    }

    mod lens {
        use super::super::LineLens;
        use markaround_text::Buffer;
        use proptest::prelude::*;

        fn full(b: &Buffer) -> Vec<u32> {
            b.line_lens(0..b.len_lines()).map(|n| n as u32).collect()
        }

        proptest! {
            /// Kept through edits, the lengths are those read afresh.
            #[test]
            fn edits_keep_line_lengths_current(
                text in "[ab\r\n]{0,40}",
                edits in prop::collection::vec((0usize..60, 0usize..6, "[xy\r\n]{0,5}"), 1..12),
            ) {
                let mut b = Buffer::open(text.as_bytes()).unwrap();
                let mut lens = LineLens::default();
                lens.get(&b);
                for (at, n, ins) in edits {
                    let len = b.len_bytes();
                    let start = b.caret_floor(at.min(len));
                    let end = b.caret_floor((start + n).min(len)).max(start);
                    let removed = b.slice(start..end).unwrap();
                    if b.replace(start..end, &ins).is_err() {
                        continue;
                    }
                    lens.edited(&b, start, &removed, ins.len());
                    let kept = lens.get(&b).to_vec();
                    prop_assert_eq!(kept, full(&b));
                }
            }
        }

        #[test]
        fn typing_in_a_line_keeps_the_revision() {
            let mut b = Buffer::open(b"one\ntwo\n").unwrap();
            let mut lens = LineLens::default();
            let rev = lens.revision(&b);
            b.replace(1..1, "x").unwrap();
            lens.edited(&b, 1, "", 1);
            assert_eq!(lens.kept(), &[5, 4, 0]);
            assert_eq!(lens.revision(&b), rev);
            b.replace(1..1, "\n").unwrap();
            lens.edited(&b, 1, "", 1);
            assert_ne!(lens.revision(&b), rev);
            assert_eq!(lens.kept(), full(&b).as_slice());
        }

        /// Several lines changed at once, though none came or went: those
        /// off screen need a new estimate.
        #[test]
        fn changing_several_lines_moves_the_revision() {
            let mut b = Buffer::open(b"one\ntwo\nend\n").unwrap();
            let mut lens = LineLens::default();
            let rev = lens.revision(&b);
            let r = b.replace(0..7, "longer\nlonger").unwrap();
            lens.edited(&b, r.start, &r.removed, r.inserted_len);
            assert_eq!(lens.kept(), full(&b).as_slice());
            assert_ne!(lens.revision(&b), rev);
        }
    }
}
