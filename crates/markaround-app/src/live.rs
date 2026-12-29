//! What is read from a Document's text, for all its views: the block index
//! kept current as the text changes (ADR-0003), decorations per visible
//! block, tables and line sizes; and from them each view's line geometry.
//!
//! Reading Mode draws what Live Preview draws, with no syntax revealed
//! anywhere: every line is drawn as if the caret were outside it, and
//! tables stay grids whatever the selection. Editing is locked
//! (`Editor::locked`); selection and copy still work, and a click on a
//! link follows it.

use crate::diagrams::{names_mermaid, DiagramBlock};
use crate::images::BlockImage;
use crate::math::MathBlock;
use crate::preview::{Cursor, LineView};
use crate::tables::RowKind;
use crate::{Editor, LINE_H};
use markaround_syntax::decorate::{decorate_with, Decorations, FencedCode};
use markaround_syntax::references::LinkDefs;
use markaround_syntax::{BlockIndex, BlockKind};
use markaround_text::{Buffer, Replaced, TextChange};
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

mod diagrams;
mod geometry;
mod links;
mod maths;
mod modes;
mod notes;
mod tables;

use diagrams::*;
pub(crate) use geometry::GeometryKey;
pub(crate) use links::{percent_decode, Target};
pub(crate) use modes::{FocusKey, ViewMode};
pub(crate) use tables::GridTable;
use tables::*;

/// The caret as Reading Mode draws lines: outside every token and line.
const NOWHERE: Cursor = Cursor {
    caret: usize::MAX,
    sel: usize::MAX..usize::MAX,
};

/// Font and line-height scale for a heading level.
pub(crate) fn heading_scale(level: Option<u8>) -> f32 {
    match level {
        Some(1) => 1.6,
        Some(2) => 1.4,
        Some(3) => 1.2,
        Some(4) => 1.1,
        _ => 1.0,
    }
}

/// What the block index needs to catch up with the buffer.
enum Pending {
    Clean,
    /// One replacement: (start, removed text, inserted length).
    One(usize, String, usize),
    /// Anything else: parse everything.
    Full,
}

/// Decorations kept for at most this many blocks; scrolling a long
/// Document must not keep every block's decorations alive.
const DECO_CACHE: usize = 512;
/// Column widths kept for at most this many tables.
const WIDTH_CACHE: usize = 64;
/// Cell widths kept for at most this many table rows.
const ROW_WIDTH_CACHE: usize = 1 << 14;

/// What is read from the Document's text, shared by its views; what belongs
/// to one view is in `ViewState` (`views.rs`).
pub(crate) struct LiveState {
    blocks: BlockIndex,
    pending: Pending,
    /// Decorations by block start; cleared on every edit.
    decos: HashMap<usize, Decorations>,
    /// Whether a block holds a fence, by its start, so Source Mode
    /// decorates a long one only if it does; cleared on every edit.
    fenced: HashMap<usize, bool>,
    /// The Document's footnotes (`notes.rs`), once asked for; dropped on
    /// every edit.
    notes: Option<notes::Definitions>,
    /// Their labels when the widths of tables were last measured.
    note_labels: std::collections::BTreeSet<String>,
    /// Where reference links lead, once asked for; dropped on every edit
    /// but one within a paragraph or heading, which defines none.
    links: Option<Rc<LinkDefs>>,
    /// What was read for them, kept across edits elsewhere.
    link_parts: Vec<markaround_syntax::references::Part>,
    /// As they were when the widths of tables were last measured.
    links_drawn: Rc<LinkDefs>,
    /// Fenced code blocks' syntax highlights (`highlight.rs`).
    pub(crate) code: crate::highlight::CodeHighlights,
    /// Lines of their own height (headings), from the block index.
    sized: Vec<(usize, f32)>,
    /// Top-level tables, in order.
    tables: Vec<TableSpan>,
    /// Every line's length, for estimating the rows of lines not shaped.
    pub(crate) lens: crate::wrap::LineLens,
    /// The lines of top-level code blocks, which don't wrap, in order.
    pub(crate) code_lines: Vec<Range<usize>>,
    /// Counts rebuilds of the line sizes and tables, so a view's geometry
    /// knows it is stale even if it was parked when they changed.
    generation: u64,
    /// Block images (`images.rs`), by line.
    images: Vec<BlockImage>,
    /// The Diagrams (`crate::diagrams`), in order, nested ones too.
    pub(crate) diagrams: Vec<DiagramBlock>,
    /// The top-level blocks looked at for them, in order.
    diagram_spans: Vec<PictureSpan>,
    /// The math on lines of its own (`crate::math`), in order, and the
    /// blocks looked at for it.
    pub(crate) maths: Vec<MathBlock>,
    math_spans: Vec<PictureSpan>,
    /// Where the Document says `$$`: only blocks that do may hold math on
    /// lines of their own.
    dollars: maths::Dollars,
    /// Blocks looked at for Diagrams (for tests of the above).
    #[cfg(test)]
    pub(crate) diagram_scans: usize,
    /// The Document says "mermaid" somewhere, so it may hold a Diagram.
    /// Edits set it from what they insert; None: to be looked at again.
    mermaid: Option<bool>,
    /// The Document path their sources were resolved against.
    images_doc: Option<PathBuf>,
    /// Measured column widths (each one's widest line and the least it
    /// wraps to) by table content key (`TableModel::key`).
    /// Keyed by content, so an edit can't make them stale.
    pub(crate) col_widths: HashMap<u64, Vec<(f32, f32)>>,
    /// Measured cell widths of one table row (each cell's widest line and
    /// the least it wraps to), by what its shaping reads (`canvas::shape::row_key`), so an
    /// edit re-measures only the row it changed.
    pub(crate) row_widths: HashMap<u64, Rc<Vec<(f32, f32)>>>,
    /// Table rows measured so far (for tests of the cache).
    #[cfg(test)]
    pub(crate) rows_measured: usize,
    /// The edits the Outline has not seen yet (`Editor::outline`).
    pub(crate) outline_changes: markaround_syntax::outline::Changes,
    fresh: bool,
    /// The last refresh built what rendered views draw from (sized lines,
    /// tables, block images): some view of the Document is rendered. The
    /// block index itself is kept in every View Mode.
    drawing: bool,
}

/// Where the text at `span` is after `edit` (start, removed length, inserted
/// length); None if the edit touched it.
fn moved(
    span: &Range<usize>,
    (start, removed, inserted): (usize, usize, usize),
) -> Option<Range<usize>> {
    if span.end < start {
        Some(span.clone())
    } else if span.start > start + removed {
        Some(span.start - removed + inserted..span.end - removed + inserted)
    } else {
        None
    }
}

/// `b` is Front Matter or may hold fenced code: a cheap look, since
/// decorating a block reads all of it, and one list may be a whole 5 MB
/// Document. `fenced` remembers what each list or quote was found to hold.
fn may_hold_fence(
    b: &markaround_syntax::Block,
    buffer: &Buffer,
    fenced: &mut HashMap<usize, bool>,
) -> bool {
    match b.kind {
        BlockKind::FrontMatter(_) => true,
        // Indented code has no fence to open it.
        BlockKind::CodeBlock => buffer
            .bytes_from(b.range.start)
            .find(|c| !matches!(c, b' ' | b'\t'))
            .is_some_and(|c| matches!(c, b'`' | b'~')),
        BlockKind::BlockQuote | BlockKind::Alert | BlockKind::List | BlockKind::Footnote => {
            *fenced.entry(b.range.start).or_insert_with(|| {
                buffer
                    .slice(b.range.clone())
                    .is_some_and(|t| t.contains("```") || t.contains("~~~"))
            })
        }
        _ => false,
    }
}

/// A block longer than this keeps plain text in Source Mode: every edit
/// decorates the blocks in view again, and one list may be a whole 5 MB
/// Document.
const SOURCE_BLOCK: usize = 64 * 1024;

/// Whether Source Mode colours `b`'s Markdown. Code and HTML are not it.
fn colours_source(b: &markaround_syntax::Block) -> bool {
    b.range.len() <= SOURCE_BLOCK
        && !matches!(
            b.kind,
            BlockKind::CodeBlock | BlockKind::FrontMatter(_) | BlockKind::Html
        )
}

impl LiveState {
    pub(crate) fn new() -> Self {
        Self {
            blocks: BlockIndex::default(),
            pending: Pending::Full,
            decos: HashMap::new(),
            fenced: HashMap::new(),
            notes: None,
            note_labels: Default::default(),
            links: None,
            link_parts: vec![],
            links_drawn: Default::default(),
            code: Default::default(),
            sized: vec![],
            tables: vec![],
            lens: Default::default(),
            code_lines: vec![],
            generation: 0,
            images: vec![],
            diagrams: vec![],
            diagram_spans: vec![],
            maths: vec![],
            math_spans: vec![],
            dollars: Default::default(),
            #[cfg(test)]
            diagram_scans: 0,
            mermaid: None,
            images_doc: None,
            col_widths: HashMap::new(),
            row_widths: HashMap::new(),
            #[cfg(test)]
            rows_measured: 0,
            outline_changes: Default::default(),
            fresh: false,
            drawing: false,
        }
    }

    /// The block index as last refreshed (`Editor::refresh_live`).
    pub(crate) fn blocks(&self) -> &BlockIndex {
        &self.blocks
    }

    /// The text of `buffer` just changed by `change`: every change to an
    /// open Document's text is told here, once, so that what is read from
    /// the text is patched where it can be rather than read again.
    pub(crate) fn follow(&mut self, buffer: &Buffer, change: TextChange) {
        let Replaced {
            start,
            removed,
            inserted_len,
        } = match change {
            TextChange::None => return,
            TextChange::Span(r) => r,
            TextChange::Wide => return self.reset(),
        };
        self.lens.edited(buffer, start, &removed, inserted_len);
        if self.mermaid == Some(false) {
            // The word may be made of both sides.
            let near = buffer
                .bytes_from(start.saturating_sub(6))
                .take(inserted_len + start.min(6) + 6);
            self.mermaid = Some(names_mermaid(near));
        }
        self.dollars
            .edited(buffer, start, removed.len(), inserted_len);
        self.outline_changes
            .edit(start, removed.len(), inserted_len);
        self.pending = match self.pending {
            Pending::Clean => Pending::One(start, removed, inserted_len),
            _ => Pending::Full,
        };
        self.decos.clear();
        self.fenced.clear();
        self.code.edited();
        self.fresh = false;
    }

    /// Remember measured column widths, keeping the cache bounded.
    pub(crate) fn keep_widths(&mut self, key: u64, w: Vec<(f32, f32)>) {
        if self.col_widths.len() >= WIDTH_CACHE {
            self.col_widths.clear();
        }
        self.col_widths.insert(key, w);
    }

    /// Remember a row's measured cell widths, keeping the cache bounded.
    pub(crate) fn keep_row_widths(&mut self, key: u64, w: Rc<Vec<(f32, f32)>>) {
        if self.row_widths.len() >= ROW_WIDTH_CACHE {
            self.row_widths.clear();
        }
        self.row_widths.insert(key, w);
    }

    /// The block image on `line`, if any, as of the last refresh.
    fn block_image(&self, line: usize) -> Option<&BlockImage> {
        let i = self.images.partition_point(|b| b.line < line);
        self.images.get(i).filter(|b| b.line == line)
    }

    /// Read everything again: the Buffer is another one, or its edits are
    /// too far apart to patch.
    pub(crate) fn reset(&mut self) {
        self.lens.invalidate();
        self.pending = Pending::Full;
        self.outline_changes = markaround_syntax::outline::Changes::All;
        self.mermaid = None;
        self.dollars = Default::default();
        self.decos.clear();
        self.fenced.clear();
        self.notes = None;
        self.links = None;
        self.link_parts.clear();
        self.code.edited();
        self.fresh = false;
    }
}

impl Editor {
    /// The text just changed by `change`: every change to it, in every
    /// View Mode, is told here once (`LiveState::follow`).
    pub(crate) fn text_changed(&mut self, change: TextChange) {
        if change != TextChange::None {
            self.view.cell_hint = None;
        }
        self.live.follow(&self.buffer, change);
    }

    /// The block images, by line, current with the buffer; none in Source
    /// Mode.
    pub(crate) fn block_images(&mut self) -> &[BlockImage] {
        self.refresh_live();
        if !self.view.mode.rendered() {
            return &[];
        }
        &self.live.images
    }

    /// The block image on `line`, if any, current with the buffer.
    pub(crate) fn block_image_at(&mut self, line: usize) -> Option<BlockImage> {
        self.refresh_live();
        if !self.view.mode.rendered() {
            return None;
        }
        self.live.block_image(line).cloned()
    }

    /// Bring the block index up to date with the buffer and, while some
    /// view is rendered, the tables and line sizes too.
    fn refresh_live(&mut self) {
        if self.live.images_doc != self.path {
            // Saved under another name: relative images resolve again.
            self.live.images_doc = self.path.clone();
            for i in 0..self.live.images.len() {
                let src = self.image_source(&self.live.images[i].dest);
                self.live.images[i].src = src;
            }
        }
        let drawing = self.any_view_rendered();
        if self.live.fresh && self.live.drawing == drawing {
            return;
        }
        // Line sizes, tables and images were dropped or never built: they
        // are read from the index, which needs no new parse.
        let started = drawing && !self.live.drawing;
        self.live.drawing = drawing;
        self.live.fresh = true;
        let pending = std::mem::replace(&mut self.live.pending, Pending::Clean);
        let buffer = &self.buffer;
        let mut edit = None;
        match pending {
            Pending::Clean if drawing && !started => return,
            Pending::Clean => {}
            Pending::One(start, removed, len) => {
                let same_lines = self.live.blocks.reparse_with(
                    |r| buffer.slice(r),
                    || buffer.text(),
                    buffer.len_bytes(),
                    start,
                    &removed,
                    len,
                );
                let one = (start, removed.len(), len);
                self.live.link_parts.retain_mut(|p| {
                    let now = moved(&p.range, one);
                    now.map(|r| p.range = r).is_some()
                });
                if same_lines {
                    self.move_notes(one);
                } else {
                    self.live.notes = None;
                    self.live.links = None;
                }
                if same_lines && drawing && !started {
                    return self.move_drawn(one);
                }
                edit = (!started).then_some(one);
            }
            Pending::Full => {
                self.live.blocks = BlockIndex::parse(&buffer.text());
                self.live.notes = None;
                self.live.links = None;
                self.live.link_parts.clear();
            }
        }
        if !drawing {
            // Only the index is kept.
            self.live.sized.clear();
            self.live.code_lines.clear();
            self.live.tables.clear();
            self.live.images.clear();
            self.live.diagrams.clear();
            self.live.diagram_spans.clear();
            self.live.maths.clear();
            self.live.math_spans.clear();
            self.view.geometry_key = None;
            self.live.generation += 1;
            return;
        }
        let mut sized = vec![];
        let mut code_lines = vec![];
        for b in self.live.blocks.blocks() {
            if matches!(b.kind, BlockKind::CodeBlock | BlockKind::FrontMatter(_)) {
                let first = self.buffer.line_of(b.range.start);
                let last = self
                    .buffer
                    .line_of(b.range.end.saturating_sub(1).max(b.range.start));
                code_lines.push(first..last + 1);
                continue;
            }
            let BlockKind::Heading(level) = b.kind else {
                continue;
            };
            let h = LINE_H * heading_scale(Some(level));
            let first = self.buffer.line_of(b.range.start);
            let mut last = self
                .buffer
                .line_of(b.range.end.saturating_sub(1).max(b.range.start));
            // A setext underline is drawn at normal height.
            if last > first && self.buffer.line_text(last).trim().starts_with(['=', '-']) {
                last -= 1;
            }
            sized.extend((first..=last).map(|l| (l, h)));
        }
        self.live.sized = sized;
        self.live.code_lines = code_lines;
        self.rebuild_tables_after(edit);
        // Only a paragraph of one line that starts `![` or `[![` may be one:
        // looked at in place, without copying each paragraph's text.
        let buffer = &self.buffer;
        let lines: Vec<usize> = self
            .live
            .blocks
            .blocks()
            .iter()
            .filter(|b| b.kind == BlockKind::Paragraph)
            .filter(|b| {
                let mut c = buffer
                    .bytes_from(b.range.start)
                    .skip_while(|c| matches!(c, b' ' | b'\t'));
                match c.next() {
                    Some(b'!') => c.next() == Some(b'['),
                    Some(b'[') => c.next() == Some(b'!') && c.next() == Some(b'['),
                    _ => false,
                }
            })
            .map(|b| {
                let last = b.range.end.saturating_sub(1).max(b.range.start);
                (buffer.line_of(b.range.start), buffer.line_of(last))
            })
            .filter(|(first, last)| first == last)
            .map(|(first, _)| first)
            .collect();
        self.live.images = lines
            .into_iter()
            .filter_map(|l| self.find_block_image(l))
            .collect();
        self.refresh_diagrams(edit);
        self.refresh_maths(edit);
    }

    /// Follow an edit (start, removed length, inserted length) that changed
    /// no line breaks and no block kinds, so the line sizes still hold.
    /// Tables after it only move; one it touches is read again.
    fn move_drawn(&mut self, edit: (usize, usize, usize)) {
        let (start, removed, len) = edit;
        let end = start + removed;
        if self
            .live
            .tables
            .iter()
            .any(|t| t.span.start <= end && start <= t.span.end)
        {
            self.rebuild_tables();
        } else {
            for t in self.live.tables.iter_mut().filter(|t| t.span.start > end) {
                t.span = t.span.start - removed + len..t.span.end - removed + len;
            }
        }
        // No line moved; the edited line may have become, or stopped being,
        // a block image.
        let line = self.buffer.line_of(start);
        self.live.images.retain(|b| b.line != line);
        if let Some(b) = self.find_block_image(line) {
            let i = self.live.images.partition_point(|x| x.line < line);
            self.live.images.insert(i, b);
        }
        // Only a paragraph or heading changed: Diagrams below it are where
        // they were, some bytes on.
        for s in &mut self.live.diagram_spans {
            if let Some(span) = moved(&s.span, edit) {
                s.span = span;
            }
        }
        self.move_maths(edit);
    }

    /// The block image on `line`: a top-level paragraph of that one line
    /// that is an image (`Image::block`).
    fn find_block_image(&mut self, line: usize) -> Option<BlockImage> {
        let text = self.buffer.line_text(line);
        let t = text.trim();
        // Most lines are not: decorate only those that may be.
        if !((t.starts_with("![") || t.starts_with("[![")) && t.ends_with([')', ']'])) {
            return None;
        }
        let start = self.buffer.line_start(line);
        let block = self
            .live
            .blocks
            .block_at(start + (text.len() - text.trim_start().len()))
            .filter(|b| b.kind == BlockKind::Paragraph)?
            .range
            .clone();
        if self
            .buffer
            .line_of(block.end.saturating_sub(1).max(block.start))
            != line
        {
            return None;
        }
        self.decorate_blocks(std::slice::from_ref(&block));
        let img = self
            .live
            .decos
            .get(&block.start)?
            .images
            .iter()
            .find(|i| i.block)?
            .clone();
        Some(BlockImage {
            line,
            src: self.image_source(&img.dest),
            dest: img.dest,
            alt: img.alt,
        })
    }

    /// The Document is a settings file (`.conf`, as MarkAround's own), not
    /// Markdown: Source Mode does not draw its comments as headings.
    fn is_conf(&self) -> bool {
        let ext = self.path.as_deref().and_then(|p| p.extension());
        ext.is_some_and(|e| e.eq_ignore_ascii_case("conf"))
    }

    /// How `line` is drawn in the current View Mode.
    pub(crate) fn line_view(&mut self, line: usize) -> LineView {
        let text = self.buffer.line_text(line);
        let source = self.view.mode == ViewMode::Source;
        if source && self.is_conf() {
            return LineView::source(&text);
        }
        self.refresh_live();
        let start = self.buffer.line_start(line);
        let end = start + text.len();
        let blocks = self.live.blocks.blocks();
        let i = blocks.partition_point(|b| b.range.end <= start);
        let on_line = blocks[i..].iter().take_while(|b| b.range.start <= end);
        if source {
            // Raw text, coloured from the same parse as Live Preview, with
            // the code of fenced blocks highlighted.
            let mut ranges = vec![];
            let mut coloured = vec![];
            let mut fenced = vec![];
            let mut row = None;
            for b in on_line {
                let fence = may_hold_fence(b, &self.buffer, &mut self.live.fenced);
                if fence {
                    fenced.push(b.range.clone());
                }
                let colours = colours_source(b);
                // Code has its own face; a long list is not coloured for
                // the fence in it.
                let code = matches!(b.kind, BlockKind::CodeBlock | BlockKind::FrontMatter(_));
                if colours || (fence && code) {
                    coloured.push(b.range.start);
                }
                if fence || colours {
                    ranges.push(b.range.clone());
                }
                if b.kind == BlockKind::Table {
                    row = Some(match line - self.buffer.line_of(b.range.start).min(line) {
                        0 => RowKind::Header,
                        1 => RowKind::Delimiter,
                        n => RowKind::Body(n - 2),
                    });
                }
            }
            self.decorate_blocks(&ranges);
            let decos: Vec<&Decorations> = coloured
                .iter()
                .filter_map(|start| self.live.decos.get(start))
                .collect();
            let mut v = LineView::source_styled(&text, start, &decos);
            if let Some(row) = row {
                v.style_table_source(row);
            }
            if !fenced.is_empty() {
                let hl = self.code_on_line(&fenced, start, end);
                v.apply_syntax(&hl);
            }
            return v;
        }
        let ranges: Vec<_> = on_line.map(|b| b.range.clone()).collect();
        self.decorate_blocks(&ranges);
        let decos: Vec<&Decorations> = ranges
            .iter()
            .filter_map(|r| self.live.decos.get(&r.start))
            .collect();
        let cur = if self.view.mode == ViewMode::Reading {
            NOWHERE
        } else {
            Cursor {
                caret: self.view.caret,
                sel: self.sel(),
            }
        };
        let maths = self.math_in(line, start, end, &decos, &cur);
        let mut v = LineView::live_with(&text, start, &decos, &cur, &maths);
        v.table = self.table_row(line, &v);
        if v.fence.is_some() {
            let hl = self.code_on_line(&ranges, start, end);
            v.apply_syntax(&hl);
        }
        v
    }

    /// The marks (document offsets) of inline token `t`, a token of a
    /// mark Live Preview drew: on every line it reaches.
    pub(crate) fn token_marks(&mut self, t: &Range<usize>) -> Vec<Range<usize>> {
        self.refresh_live();
        let blocks = self.live.blocks.blocks();
        let i = blocks.partition_point(|b| b.range.end <= t.start);
        let ranges: Vec<_> = blocks[i..]
            .iter()
            .take_while(|b| b.range.start <= t.end)
            .map(|b| b.range.clone())
            .collect();
        self.decorate_blocks(&ranges);
        let token = markaround_syntax::decorate::Reveal::Token(t.clone());
        ranges
            .iter()
            .filter_map(|r| self.live.decos.get(&r.start))
            .flat_map(|d| {
                let lo = d.marks.partition_point(|m| m.range.start < t.start);
                let hi = d.marks.partition_point(|m| m.range.start < t.end);
                d.marks.get(lo..hi.max(lo)).unwrap_or_default().iter()
            })
            .filter(|m| m.reveal == token)
            .map(|m| m.range.clone())
            .collect()
    }

    /// The highlighted code on the line from `start` to `end`, in line
    /// offsets, of the fenced blocks in the (decorated) blocks `ranges`.
    fn code_on_line(
        &mut self,
        ranges: &[Range<usize>],
        start: usize,
        end: usize,
    ) -> Vec<(Range<usize>, markaround_highlight::Role)> {
        let covers = |r: &Range<usize>| r.start <= end && r.end >= start;
        // A block already mapped is found by its start, without copying
        // its pieces.
        let fences: Vec<(usize, Option<FencedCode>)> = ranges
            .iter()
            .filter_map(|r| self.live.decos.get(&r.start))
            .flat_map(|d| d.fences.iter().filter(|f| covers(&f.range)))
            .map(|f| {
                let mapped = self.live.code.mapped(f.range.start);
                (f.range.start, (!mapped).then(|| f.clone()))
            })
            .collect();
        let mut out = vec![];
        for (at, f) in fences {
            let h = match f {
                Some(f) => self.fence_highlights(&f),
                None => self.live.code.mapped_at(at).unwrap_or_default(),
            };
            crate::highlight::on_line(&h, start, end, &mut out);
        }
        out.sort_by_key(|h| h.0.start);
        out
    }

    /// Fill the decoration cache for the blocks at `ranges`.
    fn decorate_blocks(&mut self, ranges: &[Range<usize>]) {
        // Make room first, so nothing this call adds is evicted.
        if self.live.decos.len() + ranges.len() > DECO_CACHE {
            self.live.decos.clear();
        }
        for r in ranges {
            if !self.live.decos.contains_key(&r.start) {
                let defs = self.link_defs();
                // Parse from the start of the block's first line: an
                // indented code block's range begins after its indent.
                let from = self.buffer.line_start(self.buffer.line_of(r.start));
                let d = self
                    .buffer
                    .slice(from..r.end)
                    .map(|t| {
                        let notes = self.defined_notes(&t, r);
                        let notes: Vec<&str> = notes.iter().map(String::as_str).collect();
                        decorate_with(&t, from, &notes, &defs)
                    })
                    .unwrap_or_default();
                self.live.decos.insert(r.start, d);
            }
        }
    }

    /// The fenced code block holding `offset`, its fences included, in any
    /// View Mode.
    pub(crate) fn fenced_code_at(&mut self, offset: usize) -> Option<FencedCode> {
        self.refresh_live();
        let held = |d: &Decorations| {
            d.fences
                .iter()
                .find(|f| f.range.start <= offset && offset <= f.range.end)
                .cloned()
        };
        // The blocks whose lines hold `offset`, from the start of their
        // first line (a caret before an indented or quoted fence) to their
        // end (a closing fence at the end of a Document with no final line
        // break).
        let buffer = &self.buffer;
        let b = self.live.blocks.blocks();
        let i = b.partition_point(|b| b.range.end < offset);
        let ranges: Vec<Range<usize>> = b[i..]
            .iter()
            .take_while(|b| buffer.line_start(buffer.line_of(b.range.start)) <= offset)
            .map(|b| b.range.clone())
            .collect();
        self.decorate_blocks(&ranges);
        ranges
            .iter()
            .find_map(|r| self.live.decos.get(&r.start).and_then(held))
    }

    /// The code of the fenced block `f`, found by
    /// [`fenced_code_at`](Self::fenced_code_at), without its fences: the
    /// text between them as in the file, line endings included.
    pub(crate) fn fenced_code_text(&self, f: &FencedCode) -> Option<String> {
        f.code_with(|r| self.buffer.slice(r))
    }

    /// Toggle the task checkbox whose `[ ]` or `[x]` is at `r`. Only the
    /// one character between the brackets changes, as its own undo step,
    /// and the caret stays where it is. Refuses a range that no longer
    /// holds a checkbox.
    pub(crate) fn toggle_task(&mut self, r: Range<usize>) -> bool {
        // pulldown-cmark also takes a tab as an unchecked box.
        let new = match self.buffer.slice(r.clone()).as_deref() {
            Some("[ ]" | "[\t]") => "x",
            Some("[x]" | "[X]") => " ",
            _ => return false,
        };
        self.end_composition();
        let (caret, anchor) = (self.view.caret, self.view.anchor);
        let at = r.start + 1;
        if !self.replace_range(at..at + 1, new, true) {
            return false;
        }
        self.buffer.commit_group();
        // One byte for one byte: no offset moves.
        self.view.caret = caret;
        self.view.anchor = anchor;
        self.view.follow_caret = false;
        true
    }

    /// The block index, current with the buffer, in any View Mode.
    pub(crate) fn block_index(&mut self) -> &BlockIndex {
        self.refresh_live();
        &self.live.blocks
    }

    /// The window of the Document around the caret as assistive
    /// technology sees it, from the block index.
    pub(crate) fn a11y_tree(&mut self) -> crate::a11y::DocumentTree {
        self.refresh_live();
        crate::a11y::DocumentTree::window(&self.buffer, &self.live.blocks, self.view.caret)
    }
}

#[cfg(test)]
mod tests;
