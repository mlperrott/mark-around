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
//! it was (ADR-0002). Plain paste (Ctrl+Shift+V, Cmd+Shift+V on macOS, and
//! the palette's Paste as Plain Text) inserts the text as it is, as does
//! any paste in Source Mode or into a code, HTML or math block, where text
//! is text.
//!
//! HTML-to-Markdown paste (PRD 4.6): when the clipboard also holds HTML
//! (`clipboard_html.rs`), a paste in Live Preview inserts it as Markdown
//! (`markaround_html`) in the Document's line endings, unless
//!
//! * the paste is plain, or the Document is in Source Mode;
//! * the selection starts or ends in a code block, an inline code span, an
//!   HTML or math block, or a table (grid or raw), where Markdown would be
//!   literal text or break the row: the plain text goes in, smart pasted
//!   into cells as above;
//! * the plain text is tabular: a spreadsheet's HTML table and its TSV say
//!   the same, and smart paste makes the table;
//! * the HTML is over `markaround_html::MAX_HTML`, or shows nothing.
//!
//! Then the text pastes as it would without HTML. Markdown of one
//! paragraph goes in at the caret; blocks go on lines of their own, with a
//! line break and blank line added where text shares the line (and a final
//! line break kept final), nothing outside the selection removed. One undo
//! step either way.
//!
//! Image files on the clipboard, as a file manager copies them, come
//! before all of this: a paste that is not plain inserts them as images
//! (`attach.rs`), whatever HTML or text comes with them.
//!
//! Image data on the clipboard (a screenshot, a browser's Copy Image) in a
//! format `attach::pasted_extension` writes comes next: a paste that is
//! not plain writes it to a file and inserts it as an image (`attach.rs`)
//! when it is all the clipboard says, that is when
//!
//! * the clipboard's text is absent, blank, or one URL (`http:`, `https:`,
//!   `file:` or `data:`), as browsers put an image's address with it; and
//! * its HTML is absent, shows nothing, or is one image (linked or not,
//!   its `src` inline `data:` too: `markaround_html::shows`), as browsers
//!   put an `<img>` tag with it, or is too large to read.
//!
//! Where Markdown is literal (a code block or span, Front Matter, an HTML
//! or math block, at either end of the selection), text that is not blank
//! pastes instead, URL or not; with none, the image goes in as a dropped
//! one does there, at the caret with no blank lines added.
//!
//! Otherwise the text or HTML is what was copied, and the image a picture
//! of it (a spreadsheet's cells come with one on some platforms): they
//! paste as above, and the image is ignored. Plain paste never writes an
//! image. On macOS GPUI gives no image when the pasteboard holds text too,
//! so there only an image copied alone pastes as one.
//!
//! With split Panes (`views.rs`) a paste acts on the View of the Pane
//! focus is in, which a pasted table leaves in its last cell; the
//! Document's other Views follow the inserted text when next shown.

use crate::live::ViewMode;
use crate::structure::Outcome;
use crate::Editor;
use gpui_kit::{ClipboardEntry, ClipboardItem, Context, Window};
use markaround_syntax::format::ActiveFormatFlags as Flags;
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
        if self.locked() {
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

    /// Paste the clipboard: its image files as images (`attach.rs`), else
    /// its HTML as Markdown where that applies, else its text (smart
    /// pasted); only the text when `plain`. The one paste entry point, for
    /// the keys and the palette. Asks before a paste that would drop
    /// Overflow Cells.
    pub(crate) fn paste(&mut self, plain: bool, window: &mut Window, cx: &mut Context<Self>) {
        let item = cx.read_from_clipboard();
        // Image files copied in the file manager win over any HTML or
        // text with them: images, unless the paste is plain (`attach.rs`).
        // The clipboard's HTML, once read (a trip to the platform's).
        let mut html_read = None;
        if !plain {
            // A composition in progress is committed first, as for text:
            // the selection and revision the images go by come after it.
            self.end_composition();
            if let Some(files) = item.as_ref().and_then(image_files) {
                let spot = self.selection_spot();
                self.insert_image_files(&files, spot, cx);
                return;
            }
            // Image data, when it is all the clipboard says. The text
            // first: it is in hand, and the HTML is a trip to the
            // platform's clipboard.
            if let Some(img) = item.as_ref().and_then(clipboard_image) {
                let text = item.as_ref().and_then(ClipboardItem::text);
                // Where Markdown is literal (code, Front Matter, HTML,
                // math), the clipboard's text, when it has some, rather
                // than a link to the image; with none, the image goes in
                // as a dropped one does.
                let sel = self.sel();
                let literal = text.as_deref().is_some_and(|t| !t.trim().is_empty())
                    && (self.literal_at(sel.start) || self.literal_at(sel.end));
                if !literal && text_allows_image(text.as_deref()) {
                    let html = crate::clipboard_html::read();
                    if html_allows_image(html.as_deref()) {
                        self.insert_image_data(img, cx);
                        return;
                    }
                    html_read = Some(html);
                }
            }
        }
        // HTML may come without text: a clipboard of HTML alone still
        // pastes it.
        let text = item.and_then(|i| i.text());
        let html = if !plain && self.wants_html(text.as_deref().unwrap_or_default()) {
            html_read.unwrap_or_else(crate::clipboard_html::read)
        } else {
            None
        };
        let outcome = match (html, text) {
            (Some(html), text) => self.paste_html(&html, text.as_deref().unwrap_or_default()),
            (None, Some(text)) => self.paste_text(&text, plain),
            (None, None) => return,
        };
        if let Outcome::Confirm(n) = outcome {
            self.ask_drop_overflow(n, window, cx);
        }
    }

    /// Whether a paste here takes the clipboard's HTML, as Markdown, over
    /// `text` (its plain text): see the module's rules. Asked before the
    /// HTML is read, which costs a trip to the platform clipboard.
    pub(crate) fn wants_html(&mut self, text: &str) -> bool {
        if self.locked()
            || self.live.mode != ViewMode::Live
            || self.cell_cursor().is_some()
            || self.cell_selection().is_some()
        {
            return false;
        }
        let sel = self.sel();
        if [sel.start, sel.end]
            .into_iter()
            .any(|p| self.table_span_around(p).is_some() || self.literal_at(p))
        {
            return false;
        }
        tabular::detect(text, Mode::Paste).is_none()
    }

    /// Whether Markdown at `p` is literal text: in a code block (one in a
    /// quote or list too), a code span, Front Matter, an HTML block or a
    /// math block.
    pub(crate) fn literal_at(&mut self, p: usize) -> bool {
        let block = matches!(
            self.block_around(p).and_then(|b| b.1),
            Some(
                BlockKind::CodeBlock
                    | BlockKind::FrontMatter(_)
                    | BlockKind::Html
                    | BlockKind::MathBlock
            )
        );
        let flags = self.format_flags_at(p..p);
        block || flags.contains(Flags::CODE) || flags.contains(Flags::CODE_BLOCK)
    }

    /// Paste `html` as Markdown at the selection, or `text` as
    /// `paste_text` would when the HTML gives nothing (and nothing, leaving
    /// the selection, when `text` is empty too).
    pub(crate) fn paste_html(&mut self, html: &str, text: &str) -> Outcome {
        if self.locked() {
            return Outcome::Refused;
        }
        self.end_composition();
        let eol = self.buffer.line_ending().as_str();
        let Some(md) = markaround_html::to_markdown(html, eol) else {
            if text.is_empty() {
                return Outcome::Done;
            }
            return self.paste_text(text, false);
        };
        if md.inline {
            self.insert(&md.markdown, true);
        } else {
            let sel = self.sel();
            let Some(end) = self.insert_as_block(sel, &md.markdown) else {
                return Outcome::Refused;
            };
            self.caret = end;
            self.anchor = end;
            // Blocks ending in a table leave the caret after its last
            // pipe: after the last cell's text, as `paste_as_table` leaves
            // it, so typing is a Cell Edit.
            if let Some(g) = self.grid_table_at(end) {
                self.place_in_cell(g.span.start, (usize::MAX, usize::MAX));
            }
        }
        self.buffer.commit_group();
        Outcome::Done
    }

    /// Replace `range` with `block` (blocks' text, without a final line
    /// break) on lines of its own: a line break and a blank line before it
    /// when text (or whitespace) precedes it on its line, a blank line when
    /// the line above has text, and the same after it. Unlike
    /// `replace_with_block`, nothing outside `range` is removed. Returns
    /// where the block ends; the undo group is left open.
    fn insert_as_block(&mut self, range: Range<usize>, block: &str) -> Option<usize> {
        let eol = self.buffer.line_ending().as_str();
        let (first, last) = (
            self.buffer.line_of(range.start),
            self.buffer.line_of(range.end),
        );
        let before = self
            .buffer
            .slice(self.buffer.line_start(first)..range.start)?;
        let after = self.buffer.slice(range.end..self.buffer.line_end(last))?;
        let blank = |e: &Self, l: usize| e.buffer.line_text(l).trim().is_empty();
        let lead = if !before.is_empty() {
            2
        } else {
            usize::from(first > 0 && !blank(self, first - 1))
        };
        let trail = if !after.is_empty() {
            2
        } else if last + 1 < self.buffer.len_lines() {
            usize::from(!blank(self, last + 1))
        } else {
            // On the empty line after a final line break: the Document
            // still ends with one. At the end of a last line with text, it
            // still ends without.
            usize::from(last > 0 && self.buffer.line_text(last).is_empty())
        };
        let lead = eol.repeat(lead);
        let with = format!("{lead}{block}{}", eol.repeat(trail));
        let start = range.start + lead.len();
        self.replace_raw(range, &with, true)?;
        Some(start + block.len())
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
                Some(
                    BlockKind::CodeBlock
                        | BlockKind::FrontMatter(_)
                        | BlockKind::Html
                        | BlockKind::MathBlock
                )
            )
        };
        if literal(self, sel.start) || literal(self, sel.end) {
            return None;
        }
        let eol = self.buffer.line_ending().as_str();
        let table = Table::from_cells(&grid, eol)?;
        let start = if sel.is_empty() {
            self.insert_block(&table, true)?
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
        if self.locked() || self.cell_cursor().is_some() {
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

/// The first image on the clipboard in a format a paste writes
/// (`attach::pasted_extension`).
fn clipboard_image(item: &ClipboardItem) -> Option<gpui_kit::Image> {
    item.entries().iter().find_map(|e| match e {
        ClipboardEntry::Image(img) if crate::attach::pasted_extension(img.format).is_some() => {
            Some(img.clone())
        }
        _ => None,
    })
}

/// Whether a clipboard holding an image and `text` may mean the image:
/// see the module's rules.
fn text_allows_image(text: Option<&str>) -> bool {
    text.is_none_or(|t| {
        let t = t.trim();
        t.is_empty() || is_url(t)
    })
}

/// Whether a clipboard holding an image and `html` may mean the image:
/// see the module's rules. HTML too large to read (a `data:` image's can
/// be) says no more than the text, which allows the image.
fn html_allows_image(html: Option<&str>) -> bool {
    html.is_none_or(|h| markaround_html::shows(h) != Some(markaround_html::Shows::More))
}

/// `t` is one URL of the kinds browsers put with a copied image.
fn is_url(t: &str) -> bool {
    // The scheme first: no copy of the text, and no scan of a long one
    // that is not a URL.
    ["http://", "https://", "file:", "data:"].iter().any(|p| {
        t.as_bytes()
            .get(..p.len())
            .is_some_and(|b| b.eq_ignore_ascii_case(p.as_bytes()))
    }) && !t.contains(char::is_whitespace)
}

/// The files on the clipboard, when any is an image (`attach::is_image`),
/// as a file manager copies them.
fn image_files(item: &ClipboardItem) -> Option<Vec<std::path::PathBuf>> {
    item.entries()
        .iter()
        .find_map(|e| match e {
            ClipboardEntry::ExternalPaths(p) => Some(p.paths().to_vec()),
            _ => None,
        })
        .filter(|f| f.iter().any(|p| crate::attach::is_image(p)))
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

    const HTML: &str = "<meta charset='utf-8'><h2>Title</h2><p>Some <b>bold</b> text</p>";
    const HTML_MD: &str = "## Title\n\nSome **bold** text";

    #[gpui_kit::test]
    fn html_pastes_as_markdown_blocks_on_their_own_lines(cx: &mut TestAppContext) {
        for (doc, at, want) in [
            // Mid-line: the line is split around the blocks, nothing removed.
            (
                "one two\n",
                "one ",
                "one \n\n## Title\n\nSome **bold** text\n\ntwo\n",
            ),
            // On a blank line between paragraphs: blank lines kept around.
            (
                "a\n\nb\n",
                "a\n",
                "a\n\n## Title\n\nSome **bold** text\n\nb\n",
            ),
            // At the end of a line with a line after it.
            ("a\nb\n", "a", "a\n\n## Title\n\nSome **bold** text\n\nb\n"),
            // At the end of the Document: a final line break stays final.
            ("a\n", "a\n", "a\n\n## Title\n\nSome **bold** text\n"),
            ("a", "a", "a\n\n## Title\n\nSome **bold** text"),
            ("a\nb", "a\nb", "a\nb\n\n## Title\n\nSome **bold** text"),
            ("", "", "## Title\n\nSome **bold** text"),
            // CRLF: the Document's line endings, the rest byte for byte.
            (
                "x\r\ny\r\n",
                "x",
                "x\r\n\r\n## Title\r\n\r\nSome **bold** text\r\n\r\ny\r\n",
            ),
        ] {
            let w = editor(cx, doc);
            w.update(cx, |e, _, _| {
                after(e, at);
                assert!(e.wants_html("Title Some bold text"), "{doc:?}");
                assert_eq!(e.paste_html(HTML, "Title\nSome bold text"), Outcome::Done);
                assert_eq!(e.buffer.text(), want, "{doc:?}");
                // The caret ends the pasted blocks.
                let end = want.find("text").unwrap() + 4;
                assert_eq!((e.anchor, e.caret), (end, end), "{doc:?}");
                e.undo();
                assert_eq!(e.buffer.text(), doc, "one undo step");
                assert!(!e.buffer.is_dirty());
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn html_ending_in_a_table_leaves_the_caret_in_its_last_cell(cx: &mut TestAppContext) {
        let html =
            "<p>p</p><table><tr><th>h</th><th>i</th></tr><tr><td>c</td><td>d</td></tr></table>";
        let w = editor(cx, "para\n");
        w.update(cx, |e, _, _| {
            e.move_to(e.buffer.len_bytes(), false, false);
            assert_eq!(e.paste_html(html, "x"), Outcome::Done);
            assert_eq!(cell(e), Some((1, 1)));
            e.insert("q", false);
            assert_eq!(grid(e), [["h", "i"], ["c", "dq"]]);
            assert!(
                e.buffer.text().contains("| --- | --- |"),
                "{:?}",
                e.buffer.text()
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn inline_html_goes_in_at_the_caret(cx: &mut TestAppContext) {
        let w = editor(cx, "one two\n");
        w.update(cx, |e, _, _| {
            after(e, "one ");
            e.move_to(e.caret + 3, true, false);
            let html = "<span style=\"font-weight:700\">big</span> <a href=\"https://x.org\">x</a>";
            assert_eq!(e.paste_html(html, "big x"), Outcome::Done);
            assert_eq!(e.buffer.text(), "one **big** [x](https://x.org)\n");
            e.undo();
            assert_eq!(e.buffer.text(), "one two\n");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn html_with_nothing_to_show_pastes_the_text(cx: &mut TestAppContext) {
        let w = editor(cx, "para\n");
        w.update(cx, |e, _, _| {
            after(e, "para");
            assert_eq!(
                e.paste_html("<style>p{}</style><script>x()</script>", " plain"),
                Outcome::Done
            );
            assert_eq!(e.buffer.text(), "para plain\n");
            // Too much HTML to convert: the text too.
            let big = format!("<p>{}</p>", "x".repeat(markaround_html::MAX_HTML));
            assert_eq!(e.paste_html(&big, "!"), Outcome::Done);
            assert_eq!(e.buffer.text(), "para plain!\n");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn html_is_not_wanted_where_markdown_is_literal(cx: &mut TestAppContext) {
        for (doc, at) in [
            ("```\ncode\n```\n", "co"),
            ("> ```\n> code\n> ```\n", "co"),
            ("- item\n\n  ```\n  code\n  ```\n", "co"),
            ("see `code` here\n", "`co"),
            ("| a | b |\n|---|---|\n| 1 | 2 |\n", "| 1"),
            ("<div>\nhtml\n</div>\n", "ht"),
            ("$$\nx^2\n$$\n", "x^"),
        ] {
            let w = editor(cx, doc);
            w.update(cx, |e, _, _| {
                after(e, at);
                assert!(!e.wants_html("text"), "{doc:?} at {at:?}");
            })
            .unwrap();
        }
        let w = editor(cx, "para\n\nnext\n");
        w.update(cx, |e, _, _| {
            after(e, "par");
            assert!(e.wants_html("text"));
            // Tabular text: smart paste makes the table.
            assert!(!e.wants_html("a\tb\n1\t2\n"));
            // A selection ending in a table.
            e.move_to(0, false, false);
            assert!(e.wants_html("text"));
            // Source Mode and Reading Mode.
            e.toggle_view_mode();
            assert!(!e.wants_html("text"));
            e.toggle_view_mode();
            e.toggle_reading_mode();
            assert!(!e.wants_html("text"));
            assert_eq!(e.paste_html(HTML, "x"), Outcome::Refused);
        })
        .unwrap();
        let w = editor(cx, "para\n\n| a | b |\n|---|---|\n| 1 | 2 |\n");
        w.update(cx, |e, _, _| {
            e.move_to(1, false, false);
            let in_table = e.buffer.text().find("| 1").unwrap() + 2;
            e.move_to(in_table, true, false);
            assert!(!e.wants_html("text"), "a selection ending in a table");
        })
        .unwrap();
        // A selection with either end in a code span or a code block.
        for (doc, from, to) in [
            ("see `code` here\n", "se", "`co"),
            ("see `code` here\n", "`co", "her"),
            ("para\n\n> ```\n> code\n> ```\n", "pa", "co"),
            ("> ```\n> code\n> ```\n\npara\n", "co", "pa"),
        ] {
            let w = editor(cx, doc);
            w.update(cx, |e, _, _| {
                after(e, from);
                let to = e.buffer.text().find(to).unwrap() + to.len();
                e.move_to(to, true, false);
                assert!(!e.wants_html("text"), "{doc:?} {from:?}..{to:?}");
            })
            .unwrap();
        }
    }

    /// Pasting HTML anywhere in a Document changes only the selection:
    /// the text before and after it is byte for byte what it was, the
    /// pasted text uses the Document's line endings, and one undo restores
    /// the Document (ADR-0002).
    #[gpui_kit::test]
    fn html_paste_keeps_every_other_byte(cx: &mut TestAppContext) {
        let docs = [
            "# Head\n\npara one\nline two\n\n- item\n- item 2\n\n> quote\n",
            "a\r\n\r\nb  \r\n\tc\r\n",
            "\u{feff}no newline at end",
            "  \n\n   x\n",
        ];
        let htmls = [
            HTML,
            "<b>inline</b>",
            "<ul><li>one<ul><li>two</li></ul></li></ul><pre>a\nb</pre>",
            "<table><tr><th>h</th></tr><tr><td>c</td></tr></table>",
        ];
        for doc in docs {
            let w = editor(cx, doc);
            w.update(cx, |e, _, _| {
                let text = e.buffer.text();
                let crlf = text.contains("\r\n");
                let bounds: Vec<usize> = (0..=text.len())
                    .filter(|&i| e.buffer.is_caret_boundary(i))
                    .collect();
                for &start in &bounds {
                    for &end in bounds.iter().filter(|&&b| b >= start).step_by(3) {
                        for html in htmls {
                            e.move_to(start, false, false);
                            e.move_to(end, true, false);
                            if !e.wants_html("x") {
                                continue;
                            }
                            assert_eq!(
                                e.paste_html(html, "x"),
                                Outcome::Done,
                                "{doc:?} {start}..{end} {html}"
                            );
                            let now = e.buffer.text();
                            let tail = &text[end..];
                            assert!(now.starts_with(&text[..start]), "{doc:?} {start}..{end}");
                            assert!(now.ends_with(tail), "{doc:?} {start}..{end}");
                            let new = &now[start..now.len() - tail.len()];
                            if crlf {
                                assert!(!new.replace("\r\n", "").contains('\n'), "{new:?}");
                            } else {
                                assert!(!new.contains('\r'), "{new:?}");
                            }
                            e.undo();
                            assert_eq!(e.buffer.text(), text, "{doc:?} {start}..{end} {html}");
                        }
                    }
                }
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn ctrl_v_pastes_html_and_ctrl_shift_v_its_text(cx: &mut TestAppContext) {
        cx.update(crate::bind_editor_keys);
        let w = editor(cx, "para\n\n");
        let cx = &mut VisualTestContext::from_window(w.into(), cx);
        w.update(cx, |e, window, cx| {
            e.move_to(e.buffer.len_bytes(), false, false);
            window.focus(&e.focus, cx);
            cx.write_to_clipboard(ClipboardItem::new_string("Title\nSome bold text".into()));
        })
        .unwrap();
        crate::clipboard_html::set_for_test(Some(HTML));
        let m = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        cx.simulate_keystrokes(&format!("{m}-v"));
        let text = w.update(cx, |e, _, _| e.buffer.text()).unwrap();
        assert_eq!(text, format!("para\n\n{HTML_MD}\n"));
        w.update(cx, |e, _, _| e.undo()).unwrap();
        cx.simulate_keystrokes(&format!("{m}-shift-v"));
        let text = w.update(cx, |e, _, _| e.buffer.text()).unwrap();
        assert_eq!(text, "para\n\nTitle\nSome bold text");
        crate::clipboard_html::set_for_test(None);
    }

    /// A clipboard of HTML and no text pastes the HTML; plain paste, or
    /// HTML that shows nothing, pastes nothing and keeps the selection.
    #[gpui_kit::test]
    fn html_without_text_still_pastes(cx: &mut TestAppContext) {
        cx.update(crate::bind_editor_keys);
        let w = editor(cx, "para\n\n");
        let cx = &mut VisualTestContext::from_window(w.into(), cx);
        w.update(cx, |e, window, cx| {
            e.move_to(e.buffer.len_bytes(), false, false);
            window.focus(&e.focus, cx);
        })
        .unwrap();
        assert!(cx.update(|_, cx| cx.read_from_clipboard()).is_none());
        crate::clipboard_html::set_for_test(Some(HTML));
        let m = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        cx.simulate_keystrokes(&format!("{m}-v"));
        let text = w.update(cx, |e, _, _| e.buffer.text()).unwrap();
        assert_eq!(text, format!("para\n\n{HTML_MD}\n"));
        w.update(cx, |e, _, _| e.undo()).unwrap();
        cx.simulate_keystrokes(&format!("{m}-shift-v"));
        let text = w.update(cx, |e, _, _| e.buffer.text()).unwrap();
        assert_eq!(text, "para\n\n");
        crate::clipboard_html::set_for_test(Some("<script>x()</script>"));
        w.update(cx, |e, _, _| e.move_to(0, false, false)).unwrap();
        w.update(cx, |e, _, _| e.move_to(4, true, false)).unwrap();
        cx.simulate_keystrokes(&format!("{m}-v"));
        let (text, sel) = w.update(cx, |e, _, _| (e.buffer.text(), e.sel())).unwrap();
        assert_eq!((text.as_str(), sel), ("para\n\n", 0..4));
        crate::clipboard_html::set_for_test(None);
    }

    /// Image files on the clipboard win over its HTML (and its text): a
    /// paste inserts the images, a plain paste the text, never the HTML.
    /// Files with no image among them leave the HTML to paste as Markdown.
    #[gpui_kit::test]
    fn image_files_win_over_html(cx: &mut TestAppContext) {
        use gpui_kit::{ClipboardEntry, ClipboardString, ExternalPaths};
        cx.update(crate::bind_editor_keys);
        let d = tempfile::tempdir().unwrap();
        let doc = d.path().join("doc.md");
        std::fs::write(&doc, "say hi\n").unwrap();
        let img = d.path().join("pic.png");
        std::fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
        let notes = d.path().join("notes.md");
        std::fs::write(&notes, "# notes\n").unwrap();
        let w = cx.add_window(move |_, cx| {
            let mut e = Editor::open(Some(doc), cx.focus_handle());
            e.select_range(4..6);
            e
        });
        let cx = &mut VisualTestContext::from_window(w.into(), cx);
        w.update(cx, |e, window, cx| window.focus(&e.focus, cx))
            .unwrap();
        let item = |files: Vec<std::path::PathBuf>| ClipboardItem {
            entries: vec![
                ClipboardEntry::ExternalPaths(ExternalPaths(files.into_iter().collect())),
                ClipboardEntry::String(ClipboardString::new("plain".into())),
            ],
        };
        crate::clipboard_html::set_for_test(Some("<b>bold</b>"));
        let m = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        cx.write_to_clipboard(item(vec![img.clone()]));
        cx.simulate_keystrokes(&format!("{m}-v"));
        cx.run_until_parked();
        let text = w.update(cx, |e, _, _| e.buffer.text()).unwrap();
        assert_eq!(text, "say ![pic](pic.png)\n", "the image, not the HTML");
        cx.simulate_keystrokes(&format!("{m}-shift-v"));
        cx.run_until_parked();
        let text = w.update(cx, |e, _, _| e.buffer.text()).unwrap();
        assert_eq!(text, "say ![pic](pic.png)plain\n", "plain: the text");
        cx.write_to_clipboard(item(vec![notes]));
        cx.simulate_keystrokes(&format!("{m}-v"));
        cx.run_until_parked();
        let text = w.update(cx, |e, _, _| e.buffer.text()).unwrap();
        assert_eq!(text, "say ![pic](pic.png)plain**bold**\n", "no image: HTML");
        crate::clipboard_html::set_for_test(None);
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

    #[test]
    fn an_image_wins_only_when_it_is_all_the_clipboard_says() {
        use super::{html_allows_image, text_allows_image};
        let image_wins =
            |t: Option<&str>, h: Option<&str>| text_allows_image(t) && html_allows_image(h);
        let img = r#"<img src="https://x.org/a.png" alt="A">"#;
        // Nothing else, or a browser's address and <img> tag with it.
        assert!(image_wins(None, None));
        assert!(image_wins(Some("  \n"), None));
        assert!(image_wins(Some("https://x.org/a.png"), None));
        assert!(image_wins(Some("HTTPS://x.org/a.png"), None));
        assert!(image_wins(Some("data:image/png;base64,AAAA"), None));
        assert!(image_wins(Some("https://x.org/a.png"), Some(img)));
        assert!(image_wins(
            None,
            Some(r#"<a href="https://x.org"><img src="a.png"></a>"#)
        ));
        assert!(image_wins(None, Some("<span></span>")), "HTML of nothing");
        // A browser's Copy Image of an inline image: its alt text is no
        // text of the page's.
        assert!(image_wins(
            None,
            Some(r#"<img src="data:image/png;base64,AAAA" alt="Diagram">"#)
        ));
        // Too large to read, as a large one's is: the image.
        let big = format!(
            r#"<img src="data:image/png;base64,{}">"#,
            "A".repeat(markaround_html::MAX_HTML)
        );
        assert!(image_wins(None, Some(&big)));
        // Text, or HTML that says more: what was copied.
        assert!(!image_wins(Some("Name\tQty\nPear\t3\n"), None));
        assert!(!image_wins(Some("hello"), None));
        assert!(!image_wins(Some("see https://x.org/a.png"), None));
        assert!(!image_wins(Some("x.org/a.png"), None));
        assert!(!image_wins(
            None,
            Some("<table><tr><td>1</td></tr></table>")
        ));
        assert!(!image_wins(None, Some(&format!("{img} and text"))));
        assert!(!image_wins(None, Some(&format!("{img}{img}"))));
        assert!(!image_wins(Some("hello"), Some(img)));
        // Parentheses in the address, a title, or `]` in the alt text.
        assert!(image_wins(
            Some("https://x.org/a_(1).png"),
            Some(r#"<img src="https://x.org/a_(1).png" title="x (y)" alt="a ]b[ c">"#)
        ));
    }

    #[test]
    fn a_url_is_told_by_its_scheme_whatever_the_text_around_it() {
        use super::is_url;
        assert!(is_url("FILE:///tmp/a.png"));
        assert!(is_url("Data:image/png;base64,AA"));
        // A multi-byte character across where a scheme would end.
        assert!(!is_url("httpé://x"));
        assert!(!is_url("ééééé"));
        assert!(!is_url("http"));
        assert!(!is_url(""));
        // Long text that is no URL: refused by its first bytes.
        assert!(!is_url(&"é".repeat(1 << 20)));
        assert!(!is_url("https://x.org/a b.png"));
    }

    /// Pasting image data (a screenshot) through the keys, with a fake
    /// clipboard.
    mod image_data {
        use crate::Editor;
        use gpui_kit::{
            ClipboardEntry, ClipboardItem, ClipboardString, Image, ImageFormat, TestAppContext,
            VisualTestContext, WindowHandle,
        };
        use std::path::{Path, PathBuf};

        fn key(plain: bool) -> String {
            let m = if cfg!(target_os = "macos") {
                "cmd"
            } else {
                "ctrl"
            };
            if plain {
                format!("{m}-shift-v")
            } else {
                format!("{m}-v")
            }
        }

        fn png() -> Image {
            Image::from_bytes(ImageFormat::Png, crate::images::tests_png(2, 2))
        }

        fn item(img: Image, text: Option<&str>) -> ClipboardItem {
            let mut entries = vec![ClipboardEntry::Image(img)];
            if let Some(t) = text {
                entries.push(ClipboardEntry::String(ClipboardString::new(t.into())));
            }
            ClipboardItem { entries }
        }

        /// A window on `doc.md` in `dir`, holding `bytes` (`None`:
        /// Untitled), with `select` selected and focus.
        fn open(
            cx: &mut TestAppContext,
            dir: &Path,
            bytes: Option<&[u8]>,
            select: std::ops::Range<usize>,
        ) -> (WindowHandle<Editor>, VisualTestContext) {
            cx.update(crate::bind_editor_keys);
            // The status bar's Notice has a gpui-kit button.
            crate::ribbon::init_for_tests(cx);
            let doc = bytes.map(|b| {
                let doc = dir.join("doc.md");
                std::fs::write(&doc, b).unwrap();
                doc
            });
            let w = cx.add_window(move |_, cx| {
                let mut e = Editor::open(doc, cx.focus_handle());
                e.select_range(select);
                e
            });
            let mut vcx = VisualTestContext::from_window(w.into(), cx);
            w.update(&mut vcx, |e, window, cx| window.focus(&e.focus, cx))
                .unwrap();
            (w, vcx)
        }

        fn paste(
            vcx: &mut VisualTestContext,
            w: WindowHandle<Editor>,
            clip: ClipboardItem,
            plain: bool,
        ) -> (String, Option<String>) {
            vcx.write_to_clipboard(clip);
            vcx.simulate_keystrokes(&key(plain));
            vcx.run_until_parked();
            w.update(vcx, |e, _, _| {
                (e.buffer.text(), e.status.text().map(str::to_owned))
            })
            .unwrap()
        }

        /// The files in `dir`, sorted; none when it is missing.
        fn files(dir: &Path) -> Vec<PathBuf> {
            let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
                .map(|d| d.map(|e| e.unwrap().path()).collect())
                .unwrap_or_default();
            out.sort();
            out
        }

        /// `name` is `pasted-YYYYMMDD-HHMMSS.{ext}`.
        fn stamped(name: &str, ext: &str) -> bool {
            let Some(stamp) = name
                .strip_prefix("pasted-")
                .and_then(|r| r.strip_suffix(&format!(".{ext}")))
            else {
                return false;
            };
            let b = stamp.as_bytes();
            b.len() == 15
                && b[8] == b'-'
                && b.iter()
                    .enumerate()
                    .all(|(i, c)| i == 8 || c.is_ascii_digit())
        }

        /// A screenshot pastes over the selection as a link to a new file
        /// in `assets/`: only the selection's bytes change (a BOM and CRLF
        /// kept), and one undo gives the Document's bytes back.
        #[gpui_kit::test]
        fn a_pasted_png_is_written_and_linked_in_one_undo_step(cx: &mut TestAppContext) {
            let d = tempfile::tempdir().unwrap();
            let bytes = b"\xEF\xBB\xBFsay hi\r\nmore\r\n";
            let (w, mut vcx) = open(cx, d.path(), Some(bytes), 4..6);
            let (_, status) = paste(&mut vcx, w, item(png(), None), false);
            assert_eq!(status, None);
            let written = files(&d.path().join("assets"));
            assert_eq!(written.len(), 1, "{written:?}");
            let name = written[0].file_name().unwrap().to_str().unwrap();
            assert!(stamped(name, "png"), "{name}");
            assert_eq!(
                std::fs::read(&written[0]).unwrap(),
                crate::images::tests_png(2, 2)
            );
            w.update(&mut vcx, |e, _, _| {
                let mut want = b"\xEF\xBB\xBFsay ".to_vec();
                want.extend_from_slice(format!("![](assets/{name})").as_bytes());
                want.extend_from_slice(b"\r\nmore\r\n");
                assert_eq!(e.buffer.save_bytes(), want);
                e.undo();
                assert_eq!(e.buffer.save_bytes(), bytes.to_vec());
                assert!(!e.buffer.is_dirty());
            })
            .unwrap();
        }

        /// A composition in progress is committed before the image's
        /// spot is taken, as for pasted text: its text is one undo step,
        /// the image another.
        #[gpui_kit::test]
        fn a_paste_ends_the_composition_first(cx: &mut TestAppContext) {
            use gpui_kit::EntityInputHandler;
            let d = tempfile::tempdir().unwrap();
            let (w, mut vcx) = open(cx, d.path(), Some(b"ab\n"), 2..2);
            vcx.write_to_clipboard(item(png(), None));
            w.update(&mut vcx, |e, win, cx| {
                e.replace_and_mark_text_in_range(None, "n", None, win, cx);
                assert!(e.marked.is_some());
                e.paste(false, win, cx);
                assert!(e.marked.is_none(), "ended before the image is written");
            })
            .unwrap();
            vcx.run_until_parked();
            let name = files(&d.path().join("assets"))[0]
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            w.update(&mut vcx, |e, _, _| {
                assert_eq!(e.buffer.text(), format!("abn![](assets/{name})\n"));
                e.undo();
                assert_eq!(e.buffer.text(), "abn\n");
            })
            .unwrap();
        }

        /// In code, text with the image pastes as text, a URL too; with no
        /// text, the image goes in at the caret with no blank lines added.
        #[gpui_kit::test]
        fn in_code_text_wins_and_an_image_adds_no_blank_lines(cx: &mut TestAppContext) {
            let d = tempfile::tempdir().unwrap();
            let doc = b"```\na\n\nb\n```\n";
            let (w, mut vcx) = open(cx, d.path(), Some(doc), 6..6);
            let (text, _) = paste(&mut vcx, w, item(png(), Some("https://x.org/a.png")), false);
            assert_eq!(text, "```\na\nhttps://x.org/a.png\nb\n```\n");
            assert!(!d.path().join("assets").exists());
            w.update(&mut vcx, |e, _, _| e.undo()).unwrap();
            let (text, _) = paste(&mut vcx, w, item(png(), None), false);
            let written = files(&d.path().join("assets"));
            let name = written[0].file_name().unwrap().to_str().unwrap();
            assert_eq!(text, format!("```\na\n![](assets/{name})\nb\n```\n"));
            // In a code span, too: the text.
            w.update(&mut vcx, |e, _, _| {
                e.buffer = markaround_text::Buffer::open(b"see `co` here\n").unwrap();
                e.live.reset();
                e.move_to(6, false, false);
            })
            .unwrap();
            let (text, _) = paste(&mut vcx, w, item(png(), Some("https://x.org/b.png")), false);
            assert_eq!(text, "see `chttps://x.org/b.pngo` here\n");
        }

        /// A Windows screenshot comes as BMP: it is written as PNG.
        #[gpui_kit::test]
        fn a_pasted_bmp_becomes_a_png(cx: &mut TestAppContext) {
            let d = tempfile::tempdir().unwrap();
            let (w, mut vcx) = open(cx, d.path(), Some(b"\n"), 0..0);
            let mut bmp = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(image::RgbImage::new(3, 2))
                .write_to(&mut bmp, image::ImageFormat::Bmp)
                .unwrap();
            let img = Image::from_bytes(ImageFormat::Bmp, bmp.into_inner());
            let (text, status) = paste(&mut vcx, w, item(img, None), false);
            assert_eq!(status, None);
            let written = files(&d.path().join("assets"));
            let name = written[0].file_name().unwrap().to_str().unwrap();
            assert!(stamped(name, "png"), "{name}");
            // On an empty line: a block image.
            assert_eq!(text, format!("![](assets/{name})\n"));
            let png = std::fs::read(&written[0]).unwrap();
            let back = image::load_from_memory_with_format(&png, image::ImageFormat::Png).unwrap();
            assert_eq!((back.width(), back.height()), (3, 2));
        }

        /// A name already taken (a screenshot pasted in the same second)
        /// gives `-2`, and the file there is kept.
        #[gpui_kit::test]
        fn a_taken_name_gives_the_next(cx: &mut TestAppContext) {
            let d = tempfile::tempdir().unwrap();
            let (w, mut vcx) = open(cx, d.path(), Some(b"a\n"), 1..1);
            // Taken for this second and the next few, whichever the paste
            // lands in.
            let assets = d.path().join("assets");
            std::fs::create_dir(&assets).unwrap();
            let now = jiff::ZonedDateTime::now();
            let mut taken = vec![];
            for s in 0..5 {
                let t = now.checked_add(jiff::SignedDuration::from_secs(s)).unwrap();
                let name = format!("pasted-{}.png", t.strftime("%Y%m%d-%H%M%S"));
                std::fs::write(assets.join(&name), b"mine").unwrap();
                taken.push(name);
            }
            let (text, status) = paste(&mut vcx, w, item(png(), None), false);
            assert_eq!(status, None);
            let new: Vec<PathBuf> = files(&assets)
                .into_iter()
                .filter(|p| !taken.iter().any(|t| p.ends_with(t)))
                .collect();
            assert_eq!(new.len(), 1, "{new:?}");
            let name = new[0].file_name().unwrap().to_str().unwrap();
            assert!(
                taken.iter().any(|t| t.replace(".png", "-2.png") == name),
                "{name}"
            );
            assert_eq!(text, format!("a![](assets/{name})\n"));
            for t in &taken {
                assert_eq!(std::fs::read(assets.join(t)).unwrap(), b"mine");
            }
        }

        /// An Untitled Document has no folder: refused, with a notice.
        #[gpui_kit::test]
        fn untitled_documents_refuse(cx: &mut TestAppContext) {
            let d = tempfile::tempdir().unwrap();
            let (w, mut vcx) = open(cx, d.path(), None, 0..0);
            let (text, status) = paste(&mut vcx, w, item(png(), None), false);
            assert_eq!(text, "");
            assert_eq!(
                status.as_deref(),
                Some("Save the Document first to paste images.")
            );
            assert!(files(d.path()).is_empty());
            let pending = w.update(&mut vcx, |e, _, _| e.images_pending).unwrap();
            assert_eq!(pending, 0, "nothing was set off to write a file");
        }

        /// Reading Mode and a read-only Document refuse, as a drop does,
        /// and write no file.
        #[gpui_kit::test]
        fn reading_mode_and_read_only_refuse(cx: &mut TestAppContext) {
            let d = tempfile::tempdir().unwrap();
            let (w, mut vcx) = open(cx, d.path(), Some(b"hi\n"), 0..0);
            w.update(&mut vcx, |e, _, _| {
                e.set_view_mode(crate::live::ViewMode::Reading)
            })
            .unwrap();
            let (text, status) = paste(&mut vcx, w, item(png(), None), false);
            assert_eq!(text, "hi\n");
            assert!(status.unwrap().contains("Reading Mode"));
            w.update(&mut vcx, |e, _, _| {
                e.set_view_mode(crate::live::ViewMode::Live);
                e.read_only = Some("x".into());
            })
            .unwrap();
            let (text, status) = paste(&mut vcx, w, item(png(), None), false);
            assert_eq!(text, "hi\n");
            assert!(status.unwrap().contains("read-only"));
            assert_eq!(files(d.path()), [d.path().join("doc.md")]);
        }

        /// Plain paste never writes an image: the text, or nothing.
        #[gpui_kit::test]
        fn plain_paste_ignores_the_image(cx: &mut TestAppContext) {
            let d = tempfile::tempdir().unwrap();
            let (w, mut vcx) = open(cx, d.path(), Some(b"a\n"), 1..1);
            let (text, _) = paste(&mut vcx, w, item(png(), None), true);
            assert_eq!(text, "a\n");
            let (text, _) = paste(&mut vcx, w, item(png(), Some("https://x.org/a.png")), true);
            assert_eq!(text, "ahttps://x.org/a.png\n");
            assert!(!d.path().join("assets").exists());
        }

        /// With text or HTML that says more than the image, they paste and
        /// the image is ignored; with a browser's address and <img> tag,
        /// the image pastes. Formats a paste doesn't write give the text.
        #[gpui_kit::test]
        fn image_and_text_follow_the_rule(cx: &mut TestAppContext) {
            let d = tempfile::tempdir().unwrap();
            let (w, mut vcx) = open(cx, d.path(), Some(b"para\n\n"), 6..6);
            // A spreadsheet's cells, with a picture of them: the table. Its
            // text rules out the image, and HTML, so none is read.
            let reads = crate::clipboard_html::reads_for_test();
            let (text, _) = paste(
                &mut vcx,
                w,
                item(png(), Some("Name\tQty\r\nPear\t3\r\n")),
                false,
            );
            assert!(text.starts_with("para\n\n| Name | Qty |"), "{text:?}");
            assert_eq!(crate::clipboard_html::reads_for_test(), reads);
            assert!(!d.path().join("assets").exists());
            // Words with an image: the words.
            w.update(&mut vcx, |e, _, _| {
                e.buffer = markaround_text::Buffer::open(b"x\n").unwrap();
                e.live.reset();
                e.move_to(1, false, false);
            })
            .unwrap();
            // Read once, for the paste: not for the image as well.
            let reads = crate::clipboard_html::reads_for_test();
            let (text, _) = paste(&mut vcx, w, item(png(), Some(" words")), false);
            assert_eq!(text, "x words\n");
            assert_eq!(crate::clipboard_html::reads_for_test(), reads + 1);
            // HTML with an image: its Markdown.
            crate::clipboard_html::set_for_test(Some("<p><b>bold</b></p>"));
            let (text, _) = paste(&mut vcx, w, item(png(), None), false);
            assert_eq!(text, "x words**bold**\n");
            assert!(!d.path().join("assets").exists());
            // An SVG is not written: its text pastes.
            crate::clipboard_html::set_for_test(None);
            let svg = Image::from_bytes(ImageFormat::Svg, b"<svg/>".to_vec());
            let (text, _) = paste(&mut vcx, w, item(svg, Some("!")), false);
            assert_eq!(text, "x words**bold**!\n");
            // A browser's Copy Image of an inline image: an <img> tag whose
            // `data:` src the HTML conversion drops for its alt text. The
            // image pastes, not "Diagram".
            crate::clipboard_html::set_for_test(Some(
                r#"<img src="data:image/png;base64,AAAA" alt="Diagram">"#,
            ));
            let (text, _) = paste(&mut vcx, w, item(png(), None), false);
            let written = files(&d.path().join("assets"));
            assert_eq!(written.len(), 1, "{written:?}");
            let first = written[0].file_name().unwrap().to_str().unwrap();
            assert_eq!(text, format!("x words**bold**!![](assets/{first})\n"));
            std::fs::remove_file(&written[0]).unwrap();
            w.update(&mut vcx, |e, _, _| e.undo()).unwrap();
            // A browser's Copy Image: its address and <img> tag, and the
            // image, which pastes.
            crate::clipboard_html::set_for_test(Some(r#"<img src="https://x.org/a.png">"#));
            let (text, _) = paste(&mut vcx, w, item(png(), Some("https://x.org/a.png")), false);
            crate::clipboard_html::set_for_test(None);
            let written = files(&d.path().join("assets"));
            assert_eq!(written.len(), 1, "{written:?}");
            let name = written[0].file_name().unwrap().to_str().unwrap();
            assert_eq!(text, format!("x words**bold**!![](assets/{name})\n"));
        }
    }
}
