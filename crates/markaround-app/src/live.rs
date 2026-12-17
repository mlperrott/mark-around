//! Live Preview state: the View Mode, the block index kept current as the
//! text changes (ADR-0003), decorations per visible block, and the line
//! geometry that headings make uneven.
//!
//! Reading Mode draws what Live Preview draws, with no syntax revealed
//! anywhere: every line is drawn as if the caret were outside it, and
//! tables stay grids whatever the selection. Editing is locked
//! (`Editor::locked`); selection and copy still work, and a click on a
//! link follows it.

use crate::diagrams::{names_mermaid, DiagramBlock, DiagramLook};
use crate::geometry::{Geometry, LineBox};
use crate::images::BlockImage;
use crate::preview::{Cursor, LineView};
use crate::tables::{CellView, TableModel, TableRow};
use crate::{Editor, LINE_H};
use gpui_kit::{Context, Window};
use markaround_search::index::is_markdown;
use markaround_syntax::decorate::{decorate, Decorations, FencedCode};
use markaround_syntax::{BlockIndex, BlockKind};
use markaround_text::{Buffer, Replaced, TextChange};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

/// Height of a rendered table's delimiter row: a rule under the header.
pub(crate) const TABLE_RULE_H: f32 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewMode {
    Live,
    Source,
    Reading,
}

impl ViewMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            ViewMode::Live => "Live Preview",
            ViewMode::Source => "Source Mode",
            ViewMode::Reading => "Reading Mode",
        }
    }

    /// The Document is drawn rendered (Live Preview or Reading Mode), from
    /// the block index.
    pub(crate) fn rendered(self) -> bool {
        self != ViewMode::Source
    }
}

/// What the lines Focus mode lights depend on: the text's revision, the
/// caret and the View Mode.
pub(crate) type FocusKey = (u64, usize, ViewMode);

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

/// Where following a link leads.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LinkTarget {
    /// An http(s) URL, for the OS opener.
    Web(String),
    /// A Markdown file, to open as a tab.
    File(PathBuf),
    /// Not followed; why, for the status line.
    Unsupported(String),
}

/// Resolve a link destination found in the Document at `doc`.
pub(crate) fn link_target(dest: &str, doc: Option<&Path>) -> LinkTarget {
    let dest = dest.trim();
    if let Some((scheme, rest)) = dest.split_once(':') {
        let is_scheme = scheme.len() > 1
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if is_scheme {
            let web = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
            return if web && rest.starts_with("//") {
                LinkTarget::Web(dest.to_string())
            } else {
                LinkTarget::Unsupported(format!(
                    "Only web and Markdown links can be followed: {dest}"
                ))
            };
        }
    }
    let path = dest.split(['#', '?']).next().unwrap_or("");
    let path = percent_decode(path);
    if !is_markdown(Path::new(&path)) {
        return LinkTarget::Unsupported(format!(
            "Only web and Markdown links can be followed: {dest}"
        ));
    }
    // Not absolute, nor drive-relative (`C:x.md` on Windows), so the link
    // resolves against the Document's folder.
    let rooted = Path::new(&path)
        .components()
        .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir));
    if path.starts_with(['/', '\\']) || rooted || path.contains(':') {
        return LinkTarget::Unsupported(format!(
            "Only relative Markdown links can be followed: {dest}"
        ));
    }
    let Some(dir) = doc.and_then(Path::parent) else {
        return LinkTarget::Unsupported("Save the Document to follow relative links.".into());
    };
    LinkTarget::File(dir.join(path))
}

/// Decode `%XX` escapes (a link to `my%20notes.md`). Text that does not
/// decode to UTF-8 is kept as written.
pub(crate) fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |j: usize| b.get(j).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, _, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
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

/// A top-level table block.
#[derive(Debug, Clone, PartialEq)]
struct TableSpan {
    /// From the start of its first line to the end of its last.
    span: Range<usize>,
    lines: Range<usize>,
    /// None when it can't be drawn as a grid: it is shown as raw text.
    model: Option<Rc<TableModel>>,
}

/// The top-level tables among `blocks`, each from the start of its first
/// line to the end of its last, with its grid model when `markaround-table`
/// reads it as a table covering every line. `reuse` may give a model
/// already built for a span and line count.
fn read_tables(
    blocks: &[markaround_syntax::Block],
    buffer: &markaround_text::Buffer,
    reuse: impl Fn(&Range<usize>, usize) -> Option<Rc<TableModel>>,
) -> Vec<TableSpan> {
    blocks
        .iter()
        .filter(|b| b.kind == BlockKind::Table)
        .map(|b| {
            let first = buffer.line_of(b.range.start);
            let last = buffer.line_of(b.range.end.saturating_sub(1).max(b.range.start));
            let span = buffer.line_start(first)..buffer.line_end(last);
            let n = last + 1 - first;
            let model = reuse(&span, n).or_else(|| {
                buffer
                    .slice(span.clone())
                    .and_then(|t| TableModel::build(&t))
                    .filter(|m| m.lines.len() == n)
                    .map(Rc::new)
            });
            TableSpan {
                span,
                lines: first..last + 1,
                model,
            }
        })
        .collect()
}

/// A table drawn as a grid.
pub(crate) struct GridTable {
    /// From the start of its first line to the end of its last; the
    /// model's offsets are from `span.start`.
    pub span: Range<usize>,
    pub lines: Range<usize>,
    pub model: Rc<TableModel>,
}

pub(crate) struct LiveState {
    pub mode: ViewMode,
    blocks: BlockIndex,
    pending: Pending,
    /// Decorations by block start; cleared on every edit.
    decos: HashMap<usize, Decorations>,
    /// Fenced code blocks' syntax highlights (`highlight.rs`).
    pub(crate) code: crate::highlight::CodeHighlights,
    /// Lines of their own height (headings), from the block index.
    sized: Vec<(usize, f32)>,
    /// Top-level tables, in order.
    tables: Vec<TableSpan>,
    /// What the resident view's geometry was built from; None when it
    /// must be rebuilt. The geometry and its key are the resident view's
    /// own (`views.rs`): panes of different widths or selections each keep
    /// theirs.
    pub(crate) geometry_key: Option<GeometryKey>,
    pub(crate) geometry: Rc<Geometry>,
    /// Every line's length, for estimating the rows of lines not shaped.
    pub(crate) lens: crate::wrap::LineLens,
    /// The lines of top-level code blocks, which don't wrap.
    code_lines: Vec<Range<usize>>,
    /// Counts rebuilds of the line sizes and tables, so a view's geometry
    /// knows it is stale even if it was parked when they changed.
    generation: u64,
    /// Block images (`images.rs`), by line.
    images: Vec<BlockImage>,
    /// The Diagrams (`diagrams.rs`), in order, nested ones too.
    pub(crate) diagrams: Vec<DiagramBlock>,
    /// The top-level blocks looked at for them, in order.
    diagram_spans: Vec<DiagramSpan>,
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
    /// the least it wraps to), by what its shaping reads (`canvas::row_key`), so an
    /// edit re-measures only the row it changed.
    pub(crate) row_widths: HashMap<u64, Rc<Vec<(f32, f32)>>>,
    /// Table rows measured so far (for tests of the cache).
    #[cfg(test)]
    pub(crate) rows_measured: usize,
    /// The column a caret at this offset is in, when the offset alone
    /// can't say: a missing cell of a row without a closing pipe. Set by
    /// cell navigation; ignored once the caret is elsewhere, and dropped on
    /// every edit.
    pub(crate) cell_hint: Option<(usize, usize)>,
    /// Keep the block index current in Source Mode too: assistive
    /// technology is connected and reads block roles from it.
    keep_index: bool,
    /// Keep it for the Outline panel too, which is showing this Document.
    pub(crate) outline_index: bool,
    /// Keep it for Enter and Tab in lists and quotes, which read the
    /// structure around the caret from it (PRD 4.3): set the first time
    /// one of them meets a line that may be a list item or quote line.
    list_index: bool,
    /// The Document may hold a fenced code block (it has a run of three
    /// backticks or tildes), so Source Mode keeps the index to highlight
    /// its code. Edits keep it current around where they land; None: to
    /// be looked at again, since the text changed wholesale or lost a
    /// backtick or tilde.
    fences: Option<bool>,
    /// The first line opens Front Matter, so Source Mode keeps the index
    /// to highlight it. Kept current by edits that touch that line, and
    /// looked at again with `fences`.
    front_matter: bool,
    /// Whole-Document looks for a fence (for tests).
    #[cfg(test)]
    pub(crate) fence_scans: usize,
    /// The edits the Outline has not seen yet (`Editor::outline`).
    pub(crate) outline_changes: markaround_syntax::outline::Changes,
    fresh: bool,
    /// The last refresh built what rendered views draw from (sized lines,
    /// tables, block images): some view of the Document is rendered. A
    /// Source Mode view beside a Live Preview one keeps it all current
    /// rather than dropping it, so the index is parsed once for both.
    drawing: bool,
}

/// What a view's geometry is built from: it is built again when any of
/// this changes. Not the text itself: typing in a line changes no key, and
/// painting measures the line again (`Geometry::set_rows`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GeometryKey {
    rendered: bool,
    /// The tables (indices into `tables`) shown as raw text.
    raw: Range<usize>,
    /// The block image line heights.
    images: Vec<(usize, f32)>,
    /// The Diagrams' lines, whether their source is hidden, and the height
    /// under them.
    diagrams: Vec<(Range<usize>, bool, f32)>,
    /// `LiveState::generation`, in rendered views.
    generation: u64,
    /// `LineLens::revision`: lines came or went.
    lines: u64,
    /// The wrap width's bits.
    wrap: u32,
}

/// Average character widths, in ems, for estimating rows.
const PROSE_EM: f32 = 0.5;
const MONO_EM: f32 = 0.6;

/// The bytes hold a run of three backticks or tildes: a fence, maybe.
fn has_fence(bytes: impl Iterator<Item = u8>) -> bool {
    let mut run = (0u8, 0usize);
    for b in bytes {
        run = match b {
            b'`' | b'~' if run.0 == b => (b, run.1 + 1),
            b'`' | b'~' => (b, 1),
            _ => (0, 0),
        };
        if run.1 == 3 {
            return true;
        }
    }
    false
}

/// How much of the first line `opens_front_matter` reads.
const FIRST_LINE: usize = 256;

/// The Document's first line opens Front Matter. Only so much of the line
/// is read: a longer one that may still open it counts as opening it.
fn opens_front_matter(buffer: &Buffer) -> bool {
    let head: Vec<u8> = buffer.bytes_from(0).take(FIRST_LINE).collect();
    let line = match head.iter().position(|&b| b == b'\n') {
        Some(p) => head.get(..=p).unwrap_or_default(),
        None => &head,
    };
    markaround_syntax::front_matter::opens(line)
}

/// A top-level block that may hold Diagrams, as last looked at.
struct DiagramSpan {
    /// From the start of its first line.
    span: Range<usize>,
    line: usize,
    /// How many of the Document's Diagrams are in it.
    diagrams: usize,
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

/// A block of `kind` is or may hold a fenced code block.
fn may_hold_diagram(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::CodeBlock
            | BlockKind::BlockQuote
            | BlockKind::Alert
            | BlockKind::List
            | BlockKind::Footnote
    )
}

/// Rows a line of `len` bytes is estimated to wrap to.
fn estimate_rows(len: u32, em: f32, size: f32, wrap: f32) -> u32 {
    if wrap <= 0.0 || len <= 1 {
        return 1;
    }
    let w = (len - 1) as f32 * em * size;
    ((w / wrap).ceil() as u32).max(1)
}

impl LiveState {
    pub(crate) fn new(mode: ViewMode) -> Self {
        Self {
            mode,
            blocks: BlockIndex::default(),
            pending: Pending::Full,
            decos: HashMap::new(),
            code: Default::default(),
            sized: vec![],
            tables: vec![],
            geometry_key: None,
            geometry: Rc::new(Geometry::uniform(LINE_H)),
            lens: Default::default(),
            code_lines: vec![],
            generation: 0,
            images: vec![],
            diagrams: vec![],
            diagram_spans: vec![],
            #[cfg(test)]
            diagram_scans: 0,
            mermaid: None,
            images_doc: None,
            col_widths: HashMap::new(),
            row_widths: HashMap::new(),
            #[cfg(test)]
            rows_measured: 0,
            cell_hint: None,
            keep_index: false,
            outline_index: false,
            list_index: false,
            fences: None,
            front_matter: false,
            #[cfg(test)]
            fence_scans: 0,
            outline_changes: Default::default(),
            fresh: false,
            drawing: false,
        }
    }

    /// The block index as last refreshed (`Editor::refresh_live`).
    pub(crate) fn blocks(&self) -> &BlockIndex {
        &self.blocks
    }

    /// The block index is kept in Source Mode: for assistive technology,
    /// the Outline, lists and quotes, or the highlighting of fenced code
    /// blocks, which a Document may have (`fences`).
    fn wants_index(&self) -> bool {
        self.keep_index
            || self.outline_index
            || self.list_index
            || (self.mode == ViewMode::Source && (self.fences == Some(true) || self.front_matter))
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
            TextChange::Scattered => return self.reset(),
        };
        self.lens.edited(buffer, start, &removed, inserted_len);
        if removed.contains(['`', '~']) {
            // It may have unmade the last fence.
            self.fences = None;
        } else if self.fences == Some(false) {
            // A fence it made has a backtick or tilde within two bytes of
            // what it inserted (or of where it deleted).
            let near = buffer
                .bytes_from(start.saturating_sub(2))
                .take(inserted_len + start.min(2) + 2);
            if has_fence(near) {
                self.fences = Some(true);
            }
        }
        if self.mermaid == Some(false) {
            // As for a fence: the word may be made of both sides.
            let near = buffer
                .bytes_from(start.saturating_sub(6))
                .take(inserted_len + start.min(6) + 6);
            self.mermaid = Some(names_mermaid(near));
        }
        // It touched what `opens_front_matter` reads of the first line.
        if start <= FIRST_LINE && buffer.bytes_from(0).take(start).all(|b| b != b'\n') {
            self.front_matter = opens_front_matter(buffer);
        }
        self.outline_changes
            .edit(start, removed.len(), inserted_len);
        self.pending = match self.pending {
            Pending::Clean => Pending::One(start, removed, inserted_len),
            _ => Pending::Full,
        };
        self.decos.clear();
        self.code.edited();
        self.cell_hint = None;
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

    /// Read everything again: the Buffer is another one, its edits are too
    /// far apart to patch, or what is drawn from the text changed (a mode
    /// switch).
    pub(crate) fn reset(&mut self) {
        self.lens.invalidate();
        self.pending = Pending::Full;
        self.outline_changes = markaround_syntax::outline::Changes::All;
        self.fences = None;
        self.mermaid = None;
        self.decos.clear();
        self.code.edited();
        self.cell_hint = None;
        self.fresh = false;
    }
}

impl Editor {
    /// The current geometry, borrowed: for tests.
    #[cfg(test)]
    pub(crate) fn geometry(&mut self) -> &Geometry {
        self.geometry_rc();
        &self.live.geometry
    }

    /// The current geometry, shared so a painted layout can keep the one
    /// it was painted with. Built again, with estimated rows, when what it
    /// is built from changed (`GeometryKey`); rows measured since are kept
    /// until then.
    pub(crate) fn geometry_rc(&mut self) -> Rc<Geometry> {
        self.refresh_live();
        let rendered = self.live.mode.rendered();
        let (raw, images, diagrams, generation) = if rendered {
            (
                self.raw_tables(),
                self.image_line_heights(),
                self.diagram_looks()
                    .iter()
                    .map(|d: &DiagramLook| (d.lines.clone(), d.hidden, d.under()))
                    .collect(),
                self.live.generation,
            )
        } else {
            (0..0, vec![], vec![], 0)
        };
        let key = GeometryKey {
            rendered,
            raw,
            images,
            diagrams,
            generation,
            lines: self.live.lens.revision(&self.buffer),
            wrap: self.column.width.to_bits(),
        };
        if self.live.geometry_key.as_ref() != Some(&key) {
            self.live.geometry = Rc::new(self.estimate(&key));
            self.live.geometry_key = Some(key);
        }
        self.live.geometry.clone()
    }

    /// A geometry for `key` with every line's rows estimated from its
    /// length: O(lines), with no shaping.
    fn estimate(&mut self, key: &GeometryKey) -> Geometry {
        let wrap = f32::from_bits(key.wrap);
        let lens = self.live.lens.get(&self.buffer);
        if !key.rendered {
            return Geometry::new(LINE_H, lens.len(), |l| LineBox {
                row_h: LINE_H,
                rows: estimate_rows(lens[l], MONO_EM, crate::FONT_SIZE, wrap),
                extra: 0.0,
            });
        }
        // Lines of their own: one row each, of these heights.
        let mut fixed: Vec<(usize, LineBox)> = vec![];
        // First: of two boxes for a line, the first counts.
        for (lines, hidden, under) in &key.diagrams {
            let at = if *hidden { lines.start } else { lines.end - 1 };
            fixed.extend(lines.clone().map(|l| {
                let b = match (l == at, *hidden) {
                    (true, _) => LineBox {
                        row_h: LINE_H,
                        rows: 1,
                        extra: *under,
                    },
                    (false, true) => LineBox::HIDDEN,
                    (false, false) => LineBox::plain(LINE_H),
                };
                (l, b)
            }));
        }
        for (i, t) in self.live.tables.iter().enumerate() {
            let grid = t.model.is_some() && !key.raw.contains(&i);
            for l in t.lines.clone() {
                let i = l - t.lines.start;
                let b = match t.model.as_ref().filter(|_| grid) {
                    Some(_) if i == 1 => LineBox::plain(TABLE_RULE_H),
                    // Columns share the width by what they hold, so a
                    // row's cells wrap about as its whole text would.
                    Some(m) => {
                        let cells = m.lines.get(i).map_or(&[][..], |l| &l.cells);
                        let len: usize = cells.iter().flatten().map(|c| c.len()).sum();
                        let n = m.aligns.len() as f32;
                        // A table with no room to wrap in scrolls instead.
                        let room = (wrap - 2.0 * crate::canvas::CELL_PAD * n)
                            .max(crate::canvas::MIN_CELL_W * n);
                        LineBox {
                            row_h: LINE_H,
                            rows: estimate_rows(len as u32 + 1, PROSE_EM, crate::FONT_SIZE, room),
                            extra: 0.0,
                        }
                    }
                    None => LineBox::plain(LINE_H),
                };
                fixed.push((l, b));
            }
        }
        for r in &self.live.code_lines {
            fixed.extend(r.clone().map(|l| (l, LineBox::plain(LINE_H))));
        }
        for &(l, h) in &key.images {
            fixed.push((
                l,
                LineBox {
                    row_h: LINE_H,
                    rows: 1,
                    extra: (h - LINE_H).max(0.0),
                },
            ));
        }
        fixed.sort_by_key(|f| f.0);
        let sized = &self.live.sized;
        let (mut fi, mut si) = (0, 0);
        Geometry::new(LINE_H, lens.len(), |l| {
            while fi < fixed.len() && fixed[fi].0 < l {
                fi += 1;
            }
            if let Some(&(_, b)) = fixed.get(fi).filter(|f| f.0 == l) {
                return b;
            }
            while si < sized.len() && sized[si].0 < l {
                si += 1;
            }
            let row_h = sized.get(si).filter(|s| s.0 == l).map_or(LINE_H, |s| s.1);
            let size = crate::FONT_SIZE * row_h / LINE_H;
            LineBox {
                row_h,
                rows: estimate_rows(lens[l], PROSE_EM, size, wrap),
                extra: 0.0,
            }
        })
    }

    /// The block images, by line, current with the buffer; none in Source
    /// Mode.
    pub(crate) fn block_images(&mut self) -> &[BlockImage] {
        self.refresh_live();
        if !self.live.mode.rendered() {
            return &[];
        }
        &self.live.images
    }

    /// The Diagrams, in order, current with the buffer; none in Source
    /// Mode.
    pub(crate) fn diagrams(&mut self) -> &[DiagramBlock] {
        self.refresh_live();
        if !self.live.mode.rendered() {
            return &[];
        }
        &self.live.diagrams
    }

    /// The block image on `line`, if any, current with the buffer.
    pub(crate) fn block_image_at(&mut self, line: usize) -> Option<BlockImage> {
        self.refresh_live();
        if !self.live.mode.rendered() {
            return None;
        }
        self.live.block_image(line).cloned()
    }

    /// The tables (a range of indices into `tables`) shown as raw text:
    /// those a selection or IME composition reaches into, unless it stays
    /// inside one cell. A caret alone leaves a table drawn as a grid, for
    /// Cell Edits.
    fn raw_tables(&self) -> Range<usize> {
        if self.live.mode == ViewMode::Reading {
            return 0..0;
        }
        let sel = self.sel();
        let (lo, hi) = match &self.marked {
            Some(m) => (sel.start.min(m.start), sel.end.max(m.end)),
            None => (sel.start, sel.end),
        };
        if lo == hi {
            return 0..0;
        }
        let t = &self.live.tables;
        let a = t.partition_point(|t| t.span.end < lo);
        let b = t.partition_point(|t| t.span.start <= hi).max(a);
        let in_one_cell = b == a + 1
            && t[a].model.as_ref().is_some_and(|m| {
                let at = |o: usize| o.checked_sub(t[a].span.start);
                let (Some(l), Some(h)) = (at(lo), at(hi)) else {
                    return false;
                };
                let Some((row, col)) = m.table.cell_at(l) else {
                    return false;
                };
                m.table
                    .cell_extent(row, col)
                    .is_some_and(|x| x.start <= l && h <= x.end)
            });
        if in_one_cell {
            0..0
        } else {
            a..b
        }
    }

    /// The grid table holding byte `offset` (its span, ends included).
    /// None in Source Mode, or when the table is shown as raw text.
    pub(crate) fn grid_table_at(&mut self, offset: usize) -> Option<GridTable> {
        if !self.live.mode.rendered() {
            return None;
        }
        self.refresh_live();
        let tables = &self.live.tables;
        let i = tables.partition_point(|t| t.span.end < offset);
        let t = tables.get(i).filter(|t| t.span.start <= offset)?;
        if self.raw_tables().contains(&i) {
            return None;
        }
        Some(GridTable {
            span: t.span.clone(),
            lines: t.lines.clone(),
            model: t.model.clone()?,
        })
    }

    /// `line` is in a table, grid or raw. False in Source Mode.
    pub(crate) fn in_table(&mut self, line: usize) -> bool {
        if !self.live.mode.rendered() {
            return false;
        }
        self.refresh_live();
        let t = &self.live.tables;
        let i = t.partition_point(|t| t.lines.end <= line);
        t.get(i).is_some_and(|t| t.lines.start <= line)
    }

    /// Byte `offset` is on the delimiter row of a table, grid or raw,
    /// which holds no cell: text put there would break the table. False in
    /// Source Mode, which keeps no tables.
    pub(crate) fn in_delimiter_row(&mut self, offset: usize) -> bool {
        if !self.live.mode.rendered() {
            return false;
        }
        self.refresh_live();
        let tables = &self.live.tables;
        let i = tables.partition_point(|t| t.span.end < offset);
        tables
            .get(i)
            .filter(|t| t.span.start <= offset)
            .is_some_and(|t| self.buffer.line_of(offset) == t.lines.start + 1)
    }

    /// The span of the table, grid or raw, that byte `offset` is strictly
    /// inside (not at its first byte or its end). None in Source Mode.
    pub(crate) fn table_span_around(&mut self, offset: usize) -> Option<Range<usize>> {
        if !self.live.mode.rendered() {
            return None;
        }
        self.refresh_live();
        let tables = &self.live.tables;
        let i = tables.partition_point(|t| t.span.end <= offset);
        let t = tables.get(i).filter(|t| t.span.start < offset)?;
        Some(t.span.clone())
    }

    /// The cell (row, column) a caret at `caret` in table `t` (whose first
    /// byte is at `start`) is in. None on the delimiter row.
    pub(crate) fn cell_of(
        &self,
        m: &TableModel,
        start: usize,
        caret: usize,
    ) -> Option<(usize, usize)> {
        let (row, col) = m.table.cell_at(caret.checked_sub(start)?)?;
        // A missing cell the offset can't name on its own.
        match self.live.cell_hint {
            Some((at, c))
                if at == caret && c < m.table.cols() && m.table.cell_extent(row, c).is_none() =>
            {
                Some((row, c))
            }
            _ => Some((row, col)),
        }
    }

    /// Bring the block index up to date, in any View Mode. Source Mode
    /// keeps one only while something needs it (`LiveState::wants_index`),
    /// so there it may be empty.
    pub(crate) fn refresh_live_index(&mut self) {
        self.refresh_live();
    }

    #[cfg(test)]
    pub(crate) fn refresh_live_for_tests(&mut self) {
        self.refresh_live();
    }

    /// Bring the block index, tables and line sizes up to date with the
    /// buffer.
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
        if drawing && !self.live.drawing {
            // Line sizes, tables and images were dropped or never built.
            self.live.pending = Pending::Full;
        }
        self.live.drawing = drawing;
        self.live.fresh = true;
        if !drawing {
            // Nothing to draw from; parse from scratch on switching back.
            self.live.sized.clear();
            self.live.code_lines.clear();
            self.live.tables.clear();
            self.live.images.clear();
            self.live.diagrams.clear();
            self.live.diagram_spans.clear();
            self.live.geometry_key = None;
            self.live.generation += 1;
            let l = &mut self.live;
            if l.fences.is_none()
                && l.mode == ViewMode::Source
                && !l.keep_index
                && !l.outline_index
                && !l.list_index
            {
                // Whether Source Mode needs the index for fenced code.
                l.fences = Some(has_fence(self.buffer.bytes_from(0)));
                l.front_matter = opens_front_matter(&self.buffer);
                #[cfg(test)]
                {
                    l.fence_scans += 1;
                }
            }
            if !self.live.wants_index() {
                self.live.pending = Pending::Full;
                self.live.blocks = BlockIndex::default();
                return;
            }
            // Only the block index, for assistive technology or the
            // Outline.
            let buffer = &self.buffer;
            match std::mem::replace(&mut self.live.pending, Pending::Clean) {
                Pending::Clean => {}
                Pending::One(start, removed, len) => {
                    self.live.blocks.reparse_with(
                        |r| buffer.slice(r),
                        || buffer.text(),
                        buffer.len_bytes(),
                        start,
                        &removed,
                        len,
                    );
                }
                Pending::Full => self.live.blocks = BlockIndex::parse(&buffer.text()),
            }
            return;
        }
        let pending = std::mem::replace(&mut self.live.pending, Pending::Clean);
        let buffer = &self.buffer;
        let mut edit = None;
        match pending {
            Pending::Clean => return,
            Pending::One(start, removed, len) => {
                // The fast path changes no line breaks and no block kinds,
                // so the line sizes still hold. Tables after the edit only
                // move; one the edit touches is read again.
                if self.live.blocks.reparse_with(
                    |r| buffer.slice(r),
                    || buffer.text(),
                    buffer.len_bytes(),
                    start,
                    &removed,
                    len,
                ) {
                    let end = start + removed.len();
                    if self
                        .live
                        .tables
                        .iter()
                        .any(|t| t.span.start <= end && start <= t.span.end)
                    {
                        self.rebuild_tables();
                    } else {
                        for t in self.live.tables.iter_mut().filter(|t| t.span.start > end) {
                            t.span = t.span.start - removed.len() + len
                                ..t.span.end - removed.len() + len;
                        }
                    }
                    // No line moved; the edited line may have become, or
                    // stopped being, a block image.
                    let line = self.buffer.line_of(start);
                    self.live.images.retain(|b| b.line != line);
                    if let Some(b) = self.find_block_image(line) {
                        let i = self.live.images.partition_point(|x| x.line < line);
                        self.live.images.insert(i, b);
                    }
                    // Only a paragraph or heading changed: Diagrams below it
                    // are where they were, some bytes on.
                    let edit = (start, removed.len(), len);
                    for s in &mut self.live.diagram_spans {
                        if let Some(span) = moved(&s.span, edit) {
                            s.span = span;
                        }
                    }
                    return;
                }
                edit = Some((start, removed.len(), len));
            }
            Pending::Full => self.live.blocks = BlockIndex::parse(&buffer.text()),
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
    }

    /// The Document may hold a Diagram: it says "mermaid" somewhere.
    fn says_mermaid(&mut self) -> bool {
        let buffer = &self.buffer;
        *self
            .live
            .mermaid
            .get_or_insert_with(|| names_mermaid(buffer.bytes_from(0)))
    }

    /// Find the Diagrams again after the block index changed. With `edit`,
    /// a block it did not touch that is found again where it should be
    /// keeps those it had; any other is looked at.
    fn refresh_diagrams(&mut self, edit: Option<(usize, usize, usize)>) {
        let old = std::mem::take(&mut self.live.diagrams);
        let old_spans = std::mem::take(&mut self.live.diagram_spans);
        if !self.says_mermaid() {
            return;
        }
        // By where each is now: its end, its line before and its Diagrams.
        let mut kept = HashMap::new();
        let mut i = 0;
        for s in &old_spans {
            let its = old.get(i..i + s.diagrams).unwrap_or_default();
            i += s.diagrams;
            if let Some(now) = edit.and_then(|e| moved(&s.span, e)) {
                kept.insert(now.start, (now.end, s.line, its));
            }
        }
        let blocks: Vec<Range<usize>> = self
            .live
            .blocks
            .blocks()
            .iter()
            .filter(|b| may_hold_diagram(b.kind))
            .map(|b| b.range.clone())
            .collect();
        let mut new = vec![];
        for b in blocks {
            let line = self.buffer.line_of(b.start);
            let span = self.buffer.line_start(line)..b.end;
            let had = new.len();
            match kept.get(&span.start).filter(|k| k.0 == span.end) {
                Some((_, was, its)) => new.extend(its.iter().cloned().map(|mut d| {
                    d.lines = d.lines.start - was + line..d.lines.end - was + line;
                    d
                })),
                None => new.extend(self.diagrams_in(b)),
            }
            self.live.diagram_spans.push(DiagramSpan {
                span,
                line,
                diagrams: new.len() - had,
            });
        }
        DiagramBlock::inherit(&mut new, &old);
        self.live.diagrams = new;
    }

    /// The Diagrams in the top-level block at `range`.
    fn diagrams_in(&mut self, range: Range<usize>) -> Vec<DiagramBlock> {
        #[cfg(test)]
        {
            self.live.diagram_scans += 1;
        }
        let bytes = self.buffer.bytes_from(range.start);
        if !names_mermaid(bytes.take(range.len())) {
            return vec![];
        }
        self.decorate_blocks(std::slice::from_ref(&range));
        let Some(d) = self.live.decos.get(&range.start) else {
            return vec![];
        };
        d.fences
            .iter()
            .filter_map(|f| DiagramBlock::of(f, d, &self.buffer))
            .collect()
    }

    /// The block image on `line`: a top-level paragraph of that one line
    /// that is an image (`Image::block`).
    fn find_block_image(&mut self, line: usize) -> Option<BlockImage> {
        let text = self.buffer.line_text(line);
        let t = text.trim();
        // Most lines are not: decorate only those that may be.
        if !((t.starts_with("![") || t.starts_with("[![")) && t.ends_with(')')) {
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

    /// The top-level tables as the text is now, each with its grid model
    /// when it has one, in every View Mode (Find and Replace routes a match
    /// in one through a Cell Edit, `find.rs`). Those kept for drawing when
    /// some view is rendered; otherwise read from a fresh parse of `text`,
    /// the Buffer's text now, which a Document with no `|` needs none of.
    /// The top-level tables are kept current (some view draws them), so
    /// `tables_now` reads them without parsing the Document.
    pub(crate) fn tables_kept(&mut self) -> bool {
        self.refresh_live();
        self.live.drawing
    }

    pub(crate) fn tables_now(&mut self, text: &str) -> Vec<(Range<usize>, Option<Rc<TableModel>>)> {
        self.refresh_live();
        let spans = if self.live.drawing {
            self.live
                .tables
                .iter()
                .map(|t| (t.span.clone(), t.model.clone()))
                .collect()
        } else if !text.as_bytes().contains(&b'|') {
            vec![]
        } else {
            let blocks = BlockIndex::parse(text);
            read_tables(blocks.blocks(), &self.buffer, |_, _| None)
                .into_iter()
                .map(|t| (t.span, t.model))
                .collect()
        };
        spans
    }

    /// Read every top-level table block again.
    fn rebuild_tables(&mut self) {
        self.rebuild_tables_after(None);
    }

    /// Find the top-level tables again after the block index changed.
    /// With `edit` (start, removed length, inserted length), a table whose
    /// span the edit did not touch keeps its model when it is found again
    /// at the same (shifted) span: its bytes are the same, and a model's
    /// offsets are relative to its span. Anything else is read again.
    fn rebuild_tables_after(&mut self, edit: Option<(usize, usize, usize)>) {
        let mut kept: HashMap<usize, (usize, Rc<TableModel>)> = HashMap::new();
        if let Some((start, removed, inserted)) = edit {
            for t in &self.live.tables {
                let Some(m) = &t.model else { continue };
                let span = if t.span.end < start {
                    t.span.clone()
                } else if t.span.start > start + removed {
                    t.span.start - removed + inserted..t.span.end - removed + inserted
                } else {
                    continue;
                };
                kept.insert(span.start, (span.end, m.clone()));
            }
        }
        self.live.tables = read_tables(self.live.blocks.blocks(), &self.buffer, |span, n| {
            kept.get(&span.start)
                .filter(|(end, m)| *end == span.end && m.lines.len() == n)
                .map(|(_, m)| m.clone())
        });
        self.live.geometry_key = None;
        self.live.generation += 1;
    }

    /// The table row `line` is drawn as, if it is in a table shown as a
    /// grid. `v` is the line's view.
    fn table_row(&self, line: usize, v: &LineView) -> Option<TableRow> {
        let tables = &self.live.tables;
        let i = tables.partition_point(|t| t.lines.end <= line);
        let t = tables.get(i).filter(|t| t.lines.start <= line)?;
        if self.raw_tables().contains(&i) {
            return None;
        }
        let m = t.model.as_ref()?;
        let tl = m.lines.get(line - t.lines.start)?;
        let caret = self.caret;
        // Reading Mode reveals nothing, in tables too.
        let in_table =
            t.span.start <= caret && caret <= t.span.end && self.live.mode != ViewMode::Reading;
        let caret_line = in_table.then(|| self.buffer.line_of(caret));
        // The caret's cell is drawn up to the caret, which may be in
        // whitespace just typed after its text, and up to the end of a
        // selection or composition (which stay inside the cell, or the
        // table is shown raw).
        let reach = self
            .sel()
            .end
            .max(self.marked.as_ref().map_or(0, |m| m.end))
            .max(caret);
        let caret_cell = match self.cell_of(m, t.span.start, caret) {
            Some((row, col)) if in_table && caret_line == Some(line) => m
                .table
                .cell_extent(row, col)
                .map(|x| t.span.start + x.end)
                .filter(|&end| caret <= end)
                .map(|end| (col, reach.min(end))),
            _ => None,
        };
        let line_start = self.buffer.line_start(line);
        let cells = tl
            .cells
            .iter()
            .zip(&m.aligns)
            .enumerate()
            .map(|(col, (c, &align))| CellView {
                disp: match c {
                    Some(r) => {
                        let mut end = r.end;
                        if let Some((_, reach)) = caret_cell.filter(|c| c.0 == col) {
                            end = end.max(reach.saturating_sub(line_start));
                        }
                        v.disp_of(r.start)..v.disp_of(end)
                    }
                    None => v.display.len()..v.display.len(),
                },
                align,
            })
            .collect();
        Some(TableRow {
            kind: tl.kind,
            cells,
            key: m.key,
            lines: t.lines.clone(),
            cols: m.aligns.len(),
            caret_line,
        })
    }

    /// How `line` is drawn in the current View Mode.
    pub(crate) fn line_view(&mut self, line: usize) -> LineView {
        let text = self.buffer.line_text(line);
        let source = self.live.mode == ViewMode::Source;
        self.refresh_live();
        let start = self.buffer.line_start(line);
        let end = start + text.len();
        let blocks = self.live.blocks.blocks();
        let i = blocks.partition_point(|b| b.range.end <= start);
        let on_line = blocks[i..].iter().take_while(|b| b.range.start <= end);
        if source {
            // Raw text, with the code of fenced blocks highlighted: only
            // blocks that may hold one are decorated.
            let mut v = LineView::source(&text);
            let ranges: Vec<_> = on_line
                .filter(|b| {
                    matches!(
                        b.kind,
                        BlockKind::CodeBlock
                            | BlockKind::FrontMatter(_)
                            | BlockKind::BlockQuote
                            | BlockKind::Alert
                            | BlockKind::List
                            | BlockKind::Footnote
                    )
                })
                .map(|b| b.range.clone())
                .collect();
            if ranges.is_empty() {
                return v;
            }
            self.decorate_blocks(&ranges);
            let hl = self.code_on_line(&ranges, start, end);
            v.apply_syntax(&hl);
            return v;
        }
        let ranges: Vec<_> = on_line.map(|b| b.range.clone()).collect();
        self.decorate_blocks(&ranges);
        let decos: Vec<&Decorations> = ranges
            .iter()
            .filter_map(|r| self.live.decos.get(&r.start))
            .collect();
        let cur = if self.live.mode == ViewMode::Reading {
            NOWHERE
        } else {
            Cursor {
                caret: self.caret,
                sel: self.sel(),
            }
        };
        let mut v = LineView::live(&text, start, &decos, &cur);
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
                // Parse from the start of the block's first line: an
                // indented code block's range begins after its indent.
                let from = self.buffer.line_start(self.buffer.line_of(r.start));
                let d = self
                    .buffer
                    .slice(from..r.end)
                    .map(|t| decorate(&t, from))
                    .unwrap_or_default();
                self.live.decos.insert(r.start, d);
            }
        }
    }

    /// Where the link at `offset` points, in Live Preview or Reading Mode.
    pub(crate) fn link_at(&mut self, offset: usize) -> Option<String> {
        if !self.live.mode.rendered() {
            return None;
        }
        self.refresh_live();
        let block = self.live.blocks.block_at(offset)?.range.clone();
        self.decorate_blocks(std::slice::from_ref(&block));
        self.live
            .decos
            .get(&block.start)?
            .links
            .iter()
            .find(|l| l.range.start <= offset && offset < l.range.end)
            .map(|l| l.dest.clone())
    }

    /// The fenced code block holding `offset`, its fences included, in any
    /// View Mode.
    pub(crate) fn fenced_code_at(&mut self, offset: usize) -> Option<FencedCode> {
        // The block index is current while any view is rendered, or kept
        // in Source Mode for assistive technology or the Outline.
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
        let around = |blocks: &BlockIndex| -> Vec<Range<usize>> {
            let b = blocks.blocks();
            let i = b.partition_point(|b| b.range.end < offset);
            b[i..]
                .iter()
                .take_while(|b| buffer.line_start(buffer.line_of(b.range.start)) <= offset)
                .map(|b| b.range.clone())
                .collect()
        };
        if !self.live.drawing && !self.live.wants_index() {
            // Source Mode with no block index: parse the Document once.
            let text = self.buffer.text();
            let index = BlockIndex::parse(&text);
            return around(&index).into_iter().find_map(|r| {
                let from = self.buffer.line_start(self.buffer.line_of(r.start));
                text.get(from..r.end).and_then(|t| held(&decorate(t, from)))
            });
        }
        let ranges = around(&self.live.blocks);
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
        let (caret, anchor) = (self.caret, self.anchor);
        let at = r.start + 1;
        if !self.replace_range(at..at + 1, new, true) {
            return false;
        }
        self.buffer.commit_group();
        // One byte for one byte: no offset moves.
        self.caret = caret;
        self.anchor = anchor;
        self.follow_caret = false;
        true
    }

    /// Follow a link the user Cmd/Ctrl+Clicked: web links open in the
    /// browser, relative `.md` links as a tab in this window.
    pub(crate) fn follow_link(&mut self, dest: &str, window: &mut Window, cx: &mut Context<Self>) {
        match link_target(dest, self.path.as_deref()) {
            LinkTarget::Web(url) => cx.open_url(&url),
            LinkTarget::File(path) if path.is_file() => {
                let handle = window.window_handle();
                // The Workspace can't be updated from inside this Editor's update.
                cx.defer(move |cx| crate::workspace::open_in_window(handle, path, cx));
            }
            LinkTarget::File(path) => {
                self.status.set(crate::notice::Notice::info(format!(
                    "Link target not found: {}",
                    path.display()
                )));
            }
            LinkTarget::Unsupported(why) => self.status.set(crate::notice::Notice::info(why)),
        }
    }

    /// The block index, current with the buffer, in any View Mode: kept in
    /// Source Mode too until [`drop_outline_index`](Self::drop_outline_index).
    /// For the Outline panel.
    pub(crate) fn outline_index(&mut self) -> &BlockIndex {
        if !self.live.outline_index {
            let had = self.live.wants_index();
            self.live.outline_index = true;
            if !had && !self.any_view_rendered() {
                // The Source Mode index was dropped: build it again.
                self.live.pending = Pending::Full;
                self.live.fresh = false;
            }
        }
        self.refresh_live();
        &self.live.blocks
    }

    /// The block index, current with the buffer, in any View Mode, for
    /// Enter and Tab in lists and quotes: the same structure in Source
    /// Mode as in Live Preview. Once asked for, Source Mode keeps it
    /// current for this Document, edit by edit, as for the Outline.
    pub(crate) fn list_index(&mut self) -> &BlockIndex {
        if !self.live.list_index {
            let had = self.live.wants_index();
            self.live.list_index = true;
            if !had && !self.any_view_rendered() {
                // The Source Mode index was dropped: build it again.
                self.live.pending = Pending::Full;
                self.live.fresh = false;
            }
        }
        self.refresh_live();
        &self.live.blocks
    }

    /// The Outline panel no longer shows this Document.
    pub(crate) fn drop_outline_index(&mut self) {
        if self.live.outline_index {
            self.live.outline_index = false;
            self.live.fresh = false;
        }
    }

    /// The block index, current with the buffer; `None` in Source Mode,
    /// which keeps none.
    pub(crate) fn block_index(&mut self) -> Option<&BlockIndex> {
        if self.live.mode == ViewMode::Source {
            return None;
        }
        self.refresh_live();
        Some(&self.live.blocks)
    }

    /// The block index, as `block_index`, with the buffer it indexes.
    pub(crate) fn block_index_with_text(
        &mut self,
    ) -> Option<(&BlockIndex, &markaround_text::Buffer)> {
        self.block_index()?;
        Some((&self.live.blocks, &self.buffer))
    }

    /// The window of the Document around the caret as assistive
    /// technology sees it, from the block index in either View Mode: it is
    /// kept in Source Mode too until
    /// [`drop_a11y_index`](Self::drop_a11y_index).
    pub(crate) fn a11y_tree(&mut self) -> crate::a11y::DocumentTree {
        if !self.live.keep_index {
            let had = self.live.wants_index();
            self.live.keep_index = true;
            if !had && !self.any_view_rendered() {
                // The Source Mode index was dropped: build it again.
                self.live.pending = Pending::Full;
                self.live.fresh = false;
            }
        }
        self.refresh_live();
        crate::a11y::DocumentTree::window(&self.buffer, &self.live.blocks, self.caret)
    }

    /// Assistive technology went away: Source Mode keeps no index again.
    pub(crate) fn drop_a11y_index(&mut self) {
        self.live.keep_index = false;
        self.live.fresh = false;
    }

    /// Source Mode, or back to Live Preview from it (Cmd/Ctrl+E).
    pub(crate) fn toggle_view_mode(&mut self) {
        self.set_view_mode(match self.live.mode {
            ViewMode::Source => ViewMode::Live,
            ViewMode::Live | ViewMode::Reading => ViewMode::Source,
        });
    }

    /// Reading Mode, or back to Live Preview from it (Cmd/Ctrl+Shift+E).
    pub(crate) fn toggle_reading_mode(&mut self) {
        self.set_view_mode(match self.live.mode {
            ViewMode::Reading => ViewMode::Live,
            ViewMode::Live | ViewMode::Source => ViewMode::Reading,
        });
    }

    /// Focus mode on or off.
    pub(crate) fn toggle_focus_mode(&mut self) {
        self.focus_mode = !self.focus_mode;
        self.layout = None;
    }

    /// The lines Focus mode leaves bright: those of the block at the
    /// caret, or the caret's line alone between blocks. None while Focus
    /// mode is off.
    pub(crate) fn focus_lines(&mut self) -> Option<Range<usize>> {
        if !self.focus_mode {
            return None;
        }
        // Asked on every frame: found again only when the text, the caret
        // or the View Mode changed.
        let key = (self.buffer.revision(), self.caret, self.live.mode);
        if let Some((k, lit)) = &self.focus_cache {
            if *k == key {
                return lit.clone();
            }
        }
        let lit = self.find_focus_lines();
        self.focus_cache = Some((key, lit.clone()));
        lit
    }

    fn find_focus_lines(&mut self) -> Option<Range<usize>> {
        let line = self.buffer.line_of(self.caret);
        let Some((r, _)) = self.block_around(self.caret) else {
            return Some(line..line + 1);
        };
        let first = self.buffer.line_of(r.start).min(line);
        // A block's range may end after its line break.
        let last = self
            .buffer
            .line_of(r.end.saturating_sub(1).max(r.start))
            .max(line);
        Some(first..last + 1)
    }

    pub(crate) fn set_view_mode(&mut self, mode: ViewMode) {
        if self.live.mode == mode {
            return;
        }
        // A composition is the user's text: it is kept, then editing may
        // lock.
        self.end_composition();
        self.buffer.commit_group();
        let drawn_before = self.any_view_rendered();
        self.live.mode = mode;
        if drawn_before && self.any_view_rendered() {
            // Live Preview and Reading Mode draw from the same block index,
            // decorations, tables and line sizes, which another view in a
            // rendered mode keeps current too: nothing to parse again.
            // Which tables show raw depends on the mode; the geometry
            // checks that on every use.
            self.live.cell_hint = None;
        } else {
            // Source Mode keeps the block index for assistive technology
            // and the Outline: the rendered modes' one is as good, with
            // the edits not yet applied.
            let keep = (self.live.wants_index() && self.live.mode == ViewMode::Source)
                .then(|| std::mem::replace(&mut self.live.pending, Pending::Clean));
            // The text did not change: the Outline's edits stand.
            let outline = std::mem::take(&mut self.live.outline_changes);
            self.live.reset();
            self.live.outline_changes = outline;
            if let Some(pending) = keep {
                self.live.pending = pending;
            }
        }
        self.layout = None;
        self.format_cache = Default::default();
        self.drop_table_ui();
        self.follow_caret = true;
    }
}

#[cfg(test)]
mod tests {
    use super::ViewMode;
    use crate::test_support::editor;
    use crate::{Editor, LINE_H};
    use gpui_kit::TestAppContext;
    use markaround_text::Buffer;

    /// Source Mode, which decorates blocks only to find fenced code,
    /// decorates only blocks that can hold it.
    #[gpui_kit::test]
    fn source_mode_decorates_only_blocks_that_may_hold_code(cx: &mut TestAppContext) {
        let doc = "# Title\n\nProse.\n\n```rust\nlet a;\n```\n\n> ```rust\n> let b;\n> ```\n\n| a |\n|---|\n| b |\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            e.set_view_mode(ViewMode::Source);
            for l in 0..e.buffer.len_lines() {
                e.line_view(l);
            }
            let mut starts: Vec<usize> = e.live.decos.keys().copied().collect();
            starts.sort();
            let code = doc.find("```").unwrap();
            let quote = doc.find("> ```").unwrap();
            assert_eq!(starts, [code, quote]);
            assert!(!e.live.blocks().blocks().is_empty());
        })
        .unwrap();
    }

    /// Every line's drawn size agrees with its geometry.
    fn assert_consistent(e: &mut Editor) {
        for line in 0..e.buffer.len_lines() {
            let tall = e.geometry().height(line) > LINE_H;
            let v = e.line_view(line);
            let big = crate::live::heading_scale(v.heading) > 1.0;
            assert_eq!(tall, big, "line {line}: {:?}", e.buffer.line_text(line));
        }
    }

    // Lines: 0 `# One`, 2-3 setext, 5 quoted heading, 7 indented code,
    // 9 list heading, 11 `#### Four`.
    const DOC: &str = "# One\n\nTitle\n=====\n\n> # Quoted\n\n    # indented code\n\n- ## Listed\n\n#### Four\ntext\n";

    #[gpui_kit::test]
    fn geometry_matches_line_views(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            assert_consistent(e);
            // The setext underline and nested headings are normal height.
            assert_eq!(e.geometry().height(3), LINE_H);
            assert_eq!(e.geometry().height(5), LINE_H);
            assert_eq!(e.geometry().height(7), LINE_H);
            assert_eq!(e.geometry().height(9), LINE_H);
            assert!(e.geometry().height(2) > LINE_H);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn indented_code_renders_as_code(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            let v = e.line_view(7);
            assert!(v.code_block);
            assert_eq!(v.heading, None);
            assert_eq!(v.display, "    # indented code");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn index_follows_edits_undo_and_mode_switches(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            assert_consistent(e);
            // A fast-path edit inside a heading, then one that adds a line.
            e.move_to(3, false, false);
            e.insert("x", false);
            assert_consistent(e);
            e.insert("\n\n## New\n", true);
            assert_consistent(e);
            assert!(e.geometry().height(2) > LINE_H);
            e.undo();
            assert_consistent(e);
            e.toggle_view_mode();
            assert_eq!(e.live.mode, ViewMode::Source);
            assert_eq!(e.geometry().height(0), LINE_H);
            e.insert("#", true);
            e.toggle_view_mode();
            assert_consistent(e);
        })
        .unwrap();
    }

    /// The a11y tree is the one a fresh parse of the text gives.
    fn assert_a11y_fresh(e: &mut Editor) {
        let tree = e.a11y_tree();
        let text = e.buffer.text();
        let index = markaround_syntax::BlockIndex::parse(&text);
        let fresh = crate::a11y::DocumentTree::window(&e.buffer, &index, e.caret);
        assert_eq!(tree, fresh, "{text:?}");
    }

    #[gpui_kit::test]
    fn the_a11y_tree_follows_edits_in_both_view_modes(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            assert_a11y_fresh(e);
            e.toggle_view_mode();
            assert_eq!(e.live.mode, ViewMode::Source);
            // Source Mode keeps the index while assistive technology reads
            // it, and still draws every line at one height.
            assert_a11y_fresh(e);
            e.move_to(3, false, false);
            e.insert("x", false);
            assert_a11y_fresh(e);
            e.insert("\n\n- [ ] task\n", true);
            assert_a11y_fresh(e);
            assert!(e.a11y_tree().blocks.iter().any(|b| b.kind
                == markaround_syntax::tree::NodeKind::ListItem {
                    checked: Some(false)
                }));
            assert_eq!(e.geometry().height(0), LINE_H);
            e.undo();
            assert_a11y_fresh(e);
            e.toggle_view_mode();
            assert_a11y_fresh(e);
            assert_consistent(e);
            // Without assistive technology, Source Mode drops the index.
            e.toggle_view_mode();
            e.drop_a11y_index();
            e.geometry();
            assert!(e.live.blocks.blocks().is_empty());
            assert_a11y_fresh(e);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn source_mode_keeps_a_current_a11y_index(cx: &mut TestAppContext) {
        // Found by the Neon review: switching to Source Mode with
        // assistive technology connected parsed the Document again.
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            e.a11y_tree();
            e.move_to(3, false, false);
            e.insert("x", false);
            e.toggle_view_mode();
            assert!(matches!(e.live.pending, super::Pending::One(..)));
            assert_a11y_fresh(e);
            e.toggle_view_mode();
            e.a11y_tree();
            e.toggle_view_mode();
            assert!(matches!(e.live.pending, super::Pending::Clean));
            assert_a11y_fresh(e);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn the_live_region_names_a_cell_when_the_caret_enters_it(cx: &mut TestAppContext) {
        let w = editor(cx, TABLE);
        w.update(cx, |e, _, _| {
            assert_eq!(e.live.mode, ViewMode::Live);
            e.move_to(0, false, false);
            assert_eq!(e.a11y_cell(), None);
            let one = TABLE.find("| 1").unwrap() + 2;
            e.move_to(one, false, false);
            let said = "1, a, column 1 of 2, row 1 of 2";
            assert_eq!(e.a11y_cell().as_deref(), Some(said));
            // Moving or typing inside the cell says nothing new.
            e.move_to(one + 1, false, false);
            assert_eq!(e.a11y_cell().as_deref(), Some(said));
            e.insert("2", false);
            assert_eq!(e.a11y_cell().as_deref(), Some(said));
            assert_eq!(e.a11y_snapshot().cell.as_deref(), Some(said));
            // Another cell is named, with its column header.
            let x = e.buffer.text().find("| x").unwrap() + 2;
            e.move_to(x + 4, false, false);
            assert_eq!(
                e.a11y_cell().as_deref(),
                Some("y, b, column 2 of 2, row 2 of 2")
            );
            // Out of the table, and in Source Mode, there is nothing to say.
            e.move_to(e.buffer.len_bytes(), false, false);
            assert_eq!(e.a11y_cell(), None);
            e.move_to(one, false, false);
            e.toggle_view_mode();
            assert_eq!(e.a11y_cell(), None);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_selection_request_for_another_window_is_refused(cx: &mut TestAppContext) {
        // Found by the Neon review: a request made before a moved window
        // was sent mapped onto the new window's runs.
        use gpui_kit::accesskit::{TextPosition, TextSelection};
        let text: String = (0..2000).map(|i| format!("line {i}\n")).collect();
        let w = editor(cx, &text);
        w.update(cx, |e, _, _| {
            let sel = |e: &Editor| {
                let node = e.a11y_ids.borrow().1[0];
                let at = TextPosition {
                    node,
                    character_index: 1,
                };
                TextSelection {
                    anchor: at,
                    focus: at,
                }
            };
            let sink = || crate::a11y::tests::TestSink::default();
            e.a11y_snapshot().build(&mut sink(), &e.a11y_ids);
            let old = sel(e);
            let far = e.buffer.line_start(1500);
            e.move_to(far, false, false);
            let _ = e.a11y_snapshot();
            assert!(!e.a11y_select(&old));
            assert_eq!(e.caret, far);
            // Once sent, the new window's runs can be named.
            e.a11y_snapshot().build(&mut sink(), &e.a11y_ids);
            assert!(e.a11y_select(&sel(e)));
            assert_eq!(e.caret, e.buffer.line_start(768) + 1);
        })
        .unwrap();
    }

    // Lines: 0 `para`, 2 header, 3 delimiter, 4-5 body, 7 `end`.
    const TABLE: &str = "para\n\n| a | **b** |\n|:--|--:|\n| 1 |\n| x | y | z |\n\nend\n";

    /// Each cell's text as drawn. Its ends map back to char boundaries of
    /// the line.
    fn cells(e: &mut Editor, line: usize) -> Option<Vec<String>> {
        let v = e.line_view(line);
        let text = e.buffer.line_text(line);
        let t = v.table.clone()?;
        Some(
            t.cells
                .iter()
                .map(|c| {
                    let (a, b) = (v.buf_of(c.disp.start), v.buf_of(c.disp.end));
                    assert!(a <= b && text.is_char_boundary(a) && text.is_char_boundary(b));
                    v.display.get(c.disp.clone()).unwrap_or("?").to_string()
                })
                .collect(),
        )
    }

    fn rendered(e: &mut Editor) -> bool {
        let r = e.line_view(2).table.is_some();
        assert_eq!(r, e.geometry().height(3) < LINE_H, "geometry agrees");
        r
    }

    #[gpui_kit::test]
    fn tables_render_away_from_the_caret(cx: &mut TestAppContext) {
        use crate::tables::RowKind;
        let w = editor(cx, TABLE);
        w.update(cx, |e, _, _| {
            assert!(rendered(e));
            assert_eq!(e.line_view(2).table.unwrap().kind, RowKind::Header);
            assert_eq!(e.line_view(3).table.unwrap().kind, RowKind::Delimiter);
            assert_eq!(e.geometry().height(3), super::TABLE_RULE_H);
            // Cell text maps back to the text, inline syntax hidden; a
            // missing cell is empty; the Overflow Cell `z` is not drawn.
            assert_eq!(cells(e, 2).unwrap(), ["a", "b"]);
            assert_eq!(e.line_view(2).display, "| a | b |");
            assert_eq!(cells(e, 4).unwrap(), ["1", ""]);
            assert_eq!(cells(e, 5).unwrap(), ["x", "y"]);
            assert!(e.line_view(0).table.is_none());
            // The caret anywhere in the table leaves it a grid, for Cell
            // Edits; it settles into a cell (off pipes and the delimiter).
            let a = TABLE.find("a |").unwrap();
            for at in [
                6,
                7,
                8,
                TABLE.find(":--").unwrap(),
                TABLE.find("z |").unwrap() + 3,
            ] {
                e.move_to(at, false, false);
                assert!(rendered(e), "caret at {at}");
                assert_eq!(cells(e, 4).unwrap(), ["1", ""]);
                let x = e.cell_cursor().unwrap().extent().unwrap();
                assert!(x.contains(&e.caret) || x.end == e.caret, "caret at {at}");
            }
            e.move_to(7, false, false);
            assert_eq!(e.caret, a, "off the leading pipe");
            // A selection reaching into it from outside shows it raw.
            e.move_to(0, false, false);
            e.move_to(8, true, false);
            assert!(!rendered(e));
            e.move_to(5, true, false);
            assert!(rendered(e));
            // One inside a cell doesn't; one across cells does.
            e.move_to(a, false, false);
            e.move_to(a + 1, true, false);
            assert!(rendered(e));
            e.move_to(a + 4, true, false);
            assert!(!rendered(e));
            // Nor does an IME composition in a cell; one past it does.
            e.move_to(a + 1, false, false);
            e.marked = Some(a..a + 1);
            assert!(rendered(e));
            e.marked = Some(a - 2..a + 1);
            assert!(!rendered(e));
            e.marked = None;
            assert!(rendered(e));
            // Source Mode draws it as text.
            e.toggle_view_mode();
            assert!(e.line_view(2).table.is_none());
            assert_eq!(e.geometry().height(3), LINE_H);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_cell_shows_a_selection_or_composition_into_its_padding(cx: &mut TestAppContext) {
        let w = editor(cx, "| a   | b |\n|---|---|\n");
        w.update(cx, |e, _, _| {
            e.move_to(3, false, false);
            assert_eq!(cells(e, 0).unwrap(), ["a", "b"]);
            // Selected backwards from the padding: the caret is after `a`.
            e.move_to(5, false, false);
            e.move_to(3, true, false);
            assert_eq!(cells(e, 0).unwrap(), ["a  ", "b"]);
            e.move_to(3, false, false);
            e.marked = Some(3..5);
            assert_eq!(cells(e, 0).unwrap(), ["a  ", "b"]);
            e.marked = None;
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn tables_follow_edits_and_undo(cx: &mut TestAppContext) {
        let w = editor(cx, TABLE);
        w.update(cx, |e, _, _| {
            let at_end = |e: &mut Editor| {
                let end = e.buffer.len_bytes();
                e.move_to(end, false, false);
            };
            assert_eq!(cells(e, 5).unwrap(), ["x", "y"]);
            // A one-line edit before the table (the fast path) moves it.
            e.move_to(2, false, false);
            e.insert("é", false);
            at_end(e);
            assert_eq!(cells(e, 5).unwrap(), ["x", "y"]);
            assert!(rendered(e));
            // A line added before it moves it down a line.
            e.move_to(0, false, false);
            e.insert("new\n", true);
            at_end(e);
            assert!(e.line_view(2).table.is_none());
            assert_eq!(cells(e, 3).unwrap(), ["a", "b"]);
            assert!(e.geometry().height(4) < LINE_H);
            // An edit in the table changes what is drawn.
            let at = e.buffer.text().find("| 1").unwrap() + 2;
            e.move_to(at, false, false);
            e.insert("one", true);
            at_end(e);
            assert_eq!(cells(e, 5).unwrap(), ["one1", ""]);
            // Breaking the delimiter row makes it text. (In Live Preview the
            // caret can't be on it; this is a raw edit.)
            let at = e.buffer.text().find(":--").unwrap();
            e.replace_raw(at..at, "x", true);
            at_end(e);
            assert!(e.line_view(3).table.is_none());
            assert_eq!(e.geometry().height(4), LINE_H);
            // Undo brings each state back.
            e.undo();
            at_end(e);
            assert_eq!(cells(e, 5).unwrap(), ["one1", ""]);
            e.undo();
            e.undo();
            e.undo();
            at_end(e);
            assert_eq!(e.buffer.text(), TABLE);
            assert_eq!(cells(e, 5).unwrap(), ["x", "y"]);
            assert!(rendered(e));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn incremental_tables_match_a_full_rebuild(cx: &mut TestAppContext) {
        // Two tables; typing in the paragraphs around them takes the fast
        // path, which shifts the later table instead of reading it again.
        let doc = "p\n\n| a |\n|---|\n| 1 |\n\nq\n\n|b|c|\n|-|-|\n|2|3|\n\nr\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            let snapshot = |e: &mut Editor| {
                let end = e.buffer.len_bytes();
                e.move_to(end, false, false);
                let n = e.buffer.len_lines();
                (0..n)
                    .map(|l| (e.line_view(l), e.geometry().height(l)))
                    .collect::<Vec<_>>()
            };
            for (find, typed) in [
                ("q\n", "xyz"),
                ("p\n", "é😀"),
                ("r\n", "w"),
                // Line breaks and edits in or next to a table take the window
                // reparse, which keeps the models of untouched tables.
                ("q\n", "a\n\nb"),
                ("p\n", "\n\n"),
                ("| 1 |", "|"),
                ("|2|3|", "\r\n|4|5|\n"),
                ("\n\nwr", "\nx"),
                ("|b|c|", "z\n\n"),
            ] {
                // Raw edits, which may break or join table lines (typing in
                // a cell is a Cell Edit, tested in `cells.rs`).
                let at = e.buffer.text().find(find).unwrap();
                e.move_to(at, false, false);
                e.replace_raw(at..at, typed, false);
                let fast = snapshot(e);
                let tables = e.live.tables.clone();
                e.live.reset();
                assert_eq!(fast, snapshot(e), "after typing {typed:?}");
                assert_eq!(tables, e.live.tables, "after typing {typed:?}");
            }
        })
        .unwrap();
    }

    /// Undoing a run of typing, or edits made together, patches the block
    /// index as typing does: nothing is parsed from scratch.
    #[gpui_kit::test]
    fn undo_and_redo_are_patched(cx: &mut TestAppContext) {
        use super::Pending;
        let w = editor(cx, "# One\n\npara\n\n| a |\n|---|\n| 1 |\n\nend\n");
        w.update(cx, |e, _, _| {
            let patched = |e: &mut Editor, what: &str| {
                assert!(matches!(e.live.pending, Pending::One(..)), "{what}");
                e.refresh_live();
            };
            e.refresh_live();
            let at = e.buffer.text().find("para").unwrap();
            e.move_to(at, false, false);
            for c in ["o", "n", "e"] {
                e.insert(c, false);
                e.refresh_live();
            }
            // The step alone: the caret's move reads the index at once.
            let done = e.buffer.undo().unwrap();
            assert_eq!(e.buffer.text().find("para"), Some(at), "one step");
            e.live.follow(&e.buffer, done.change);
            patched(e, "undo of a run of typing");
            let done = e.buffer.redo().unwrap();
            e.live.follow(&e.buffer, done.change);
            patched(e, "redo of it");
            let change = e.buffer.replace_all(&[(2..5, "Two"), (at..at + 3, "")]);
            e.live.follow(&e.buffer, change.unwrap());
            patched(e, "two edits together");
        })
        .unwrap();
    }

    /// After any run of edits, undos, redos, reloads and cancelled edits,
    /// what was patched is what a newly opened Document would show.
    #[gpui_kit::test]
    fn patched_state_matches_a_new_document(cx: &mut TestAppContext) {
        use proptest::prelude::*;
        use proptest::test_runner::{Config, TestRunner};
        const DOC: &str = "# One\n\npara `c`\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n\
            ```rust\nfn x() {}\n```\n\nSet\n===\n\n![i](i.png)\n\n\
            ```mermaid\nflowchart TD\n  A --> B\n```\n\n- [ ] t\n  - u\n\nend\n";
        const PIECES: &[&str] = &[
            "x",
            "\n",
            "\n\n",
            "\r\n",
            "\r",
            "é",
            "|",
            "`",
            "```",
            "~~~\n",
            "# ",
            "---\n",
            "===\n",
            "![i](j.png)",
            "- ",
            "> ",
            "mermaid",
            "| c |\n|---|\n",
            "",
        ];
        let state = |e: &mut Editor| {
            let end = e.buffer.len_bytes();
            e.move_to(end, false, false);
            let lines: Vec<_> = (0..e.buffer.len_lines())
                .map(|l| (e.line_view(l), e.geometry().height(l)))
                .collect();
            let outline: Vec<_> = (e.outline().headings().iter())
                .map(|h| (h.range.clone(), h.level, h.title.clone()))
                .collect();
            (
                lines,
                outline,
                e.live.blocks.blocks().to_vec(),
                e.live.tables.clone(),
                e.live.images.iter().map(|i| i.line).collect::<Vec<_>>(),
                e.live
                    .diagrams
                    .iter()
                    .map(|d| d.lines.clone())
                    .collect::<Vec<_>>(),
            )
        };
        let op = (
            0..9u8,
            any::<prop::sample::Index>(),
            0..12usize,
            proptest::collection::vec(prop::sample::select(PIECES), 1..4),
        );
        let cases = std::env::var("PROPTEST_CASES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(48);
        let mut runner = TestRunner::new_with_rng(
            Config {
                cases,
                failure_persistence: None,
                ..Config::default()
            },
            proptest::test_runner::TestRng::deterministic_rng(Default::default()),
        );
        let w = editor(cx, "");
        let new = editor(cx, "");
        let cx = std::cell::RefCell::new(cx);
        runner
            .run(
                &(proptest::collection::vec(op, 1..12), any::<bool>()),
                |(ops, source)| {
                    let cx = &mut **cx.borrow_mut();
                    let open = |e: &mut Editor, text: &str| {
                        e.buffer = Buffer::open(text.as_bytes()).unwrap();
                        e.live = super::LiveState::new(if source {
                            ViewMode::Source
                        } else {
                            ViewMode::Live
                        });
                        e.outline = Default::default();
                        (e.caret, e.anchor) = (0, 0);
                    };
                    w.update(cx, |e, _, _| open(e, DOC)).unwrap();
                    for (op, at, n, typed) in ops {
                        let (got, text) = w
                            .update(cx, |e, _, _| {
                                let len = e.buffer.len_bytes();
                                let at = e.buffer.caret_floor(at.index(len + 1));
                                let end = e.buffer.caret_floor(at + n);
                                match op {
                                    0 | 1 => e.undo(),
                                    2 => e.redo(),
                                    3 => {
                                        let disk = typed.concat() + &e.buffer.text();
                                        assert!(e.apply_disk(disk.as_bytes()));
                                    }
                                    4 => {
                                        let edits = [(at..end, typed[0]), (len..len, "z")];
                                        if end < len {
                                            assert!(e.replace_in_place(&edits));
                                        }
                                    }
                                    5 => {
                                        let done = e.edit_together(|e| {
                                            for t in &typed {
                                                e.replace_raw(at..at, t, false);
                                            }
                                            false
                                        });
                                        assert!(!done);
                                    }
                                    _ => {
                                        e.move_to(at, false, false);
                                        e.replace_raw(at..end, typed[0], true);
                                        for t in typed.iter().skip(1) {
                                            e.replace_raw(e.caret..e.caret, t, false);
                                            e.refresh_live();
                                        }
                                    }
                                }
                                (state(e), e.buffer.text())
                            })
                            .unwrap();
                        let want = new
                            .update(cx, |e, _, _| {
                                open(e, &text);
                                state(e)
                            })
                            .unwrap();
                        prop_assert_eq!(got, want, "after {} in {:?}", op, text);
                    }
                    Ok(())
                },
            )
            .unwrap();
    }

    /// The `[ ]` / `[x]` of the task on line `n`, as `toggle_task` takes it.
    fn task_range(e: &mut Editor, n: usize) -> std::ops::Range<usize> {
        let caret = e.buffer.len_bytes();
        e.move_to(caret, false, false);
        let v = e.line_view(n);
        let start = e.buffer.line_start(n);
        let t = v.tasks.first().expect("a task checkbox");
        start + t.buf.start..start + t.buf.end
    }

    #[gpui_kit::test]
    fn toggling_a_task_changes_one_byte_as_one_undo_step(cx: &mut TestAppContext) {
        // CRLF, a BOM, odd spacing and non-ASCII text all survive.
        let bytes = "\u{feff}- [ ]  todo é\r\n-   [X] done\r\n\r\nend  \r\n".as_bytes();
        let w = cx.add_window(move |_, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(bytes).unwrap();
            e.live.reset();
            e
        });
        w.update(cx, |e, _, _| {
            let r = task_range(e, 0);
            let caret = e.caret;
            assert!(e.toggle_task(r.clone()));
            assert_eq!(e.caret, caret, "the caret stays put");
            assert!(e.buffer.is_dirty());
            let saved = e.buffer.save_bytes();
            let want = "\u{feff}- [x]  todo é\r\n-   [X] done\r\n\r\nend  \r\n";
            assert_eq!(saved, want.as_bytes());
            // Untouched Text: every other byte is the same.
            let diff = saved.iter().zip(bytes).filter(|(a, b)| a != b).count();
            assert_eq!((diff, saved.len()), (1, bytes.len()));
            // And back, on the upper-case one.
            let r2 = task_range(e, 1);
            assert!(e.toggle_task(r2));
            assert!(e.buffer.save_bytes().windows(3).any(|w| w == b"[ ]"));
            // Each toggle is its own undo step; undoing both restores the file.
            e.undo();
            assert_eq!(e.buffer.save_bytes(), want.as_bytes());
            e.undo();
            assert_eq!(e.buffer.save_bytes(), bytes);
            assert!(!e.buffer.is_dirty());
            // A range that no longer holds a checkbox is refused.
            assert!(!e.toggle_task(r.start + 1..r.end + 1));
            assert!(!e.toggle_task(r.start..r.end + 99));
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
        // A tab in the box is unchecked too, and the box is `[\t]` alone.
        let w = editor(cx, "-   \t[\t] tab\n\nend\n");
        w.update(cx, |e, _, _| {
            let r = task_range(e, 0);
            assert_eq!(e.buffer.slice(r.clone()).as_deref(), Some("[\t]"));
            assert!(e.toggle_task(r));
            assert_eq!(e.buffer.text(), "-   \t[x] tab\n\nend\n");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn links_are_found_only_in_live_preview(cx: &mut TestAppContext) {
        let w = editor(cx, "see [x](https://e.com/a) now\n");
        w.update(cx, |e, _, _| {
            assert_eq!(e.link_at(6).as_deref(), Some("https://e.com/a"));
            assert_eq!(e.link_at(1), None);
            e.toggle_view_mode();
            assert_eq!(e.link_at(6), None);
        })
        .unwrap();
    }

    #[test]
    fn link_targets() {
        use super::{link_target, LinkTarget};
        use std::path::Path;
        let doc = Path::new("/notes/a.md");
        let web = |s: &str| LinkTarget::Web(s.into());
        assert_eq!(
            link_target("https://e.com", Some(doc)),
            web("https://e.com")
        );
        assert_eq!(link_target(" HTTP://e.com ", None), web("HTTP://e.com"));
        assert_eq!(
            link_target("sub/my%20b.md#top", Some(doc)),
            LinkTarget::File("/notes/sub/my b.md".into())
        );
        assert_eq!(
            link_target("../c.MARKDOWN?x", Some(doc)),
            LinkTarget::File("/notes/../c.MARKDOWN".into())
        );
        for ext in ["markdown", "mdown", "mkd"] {
            assert_eq!(
                link_target(&format!("d.{ext}"), Some(doc)),
                LinkTarget::File(format!("/notes/d.{ext}").into())
            );
        }
        for bad in [
            "mailto:a@b.c",
            "file:///etc/x.md",
            "javascript:x",
            "/abs.md",
            "img.png",
            "x.mdx",
            "dir.md/",
            "dir.md/.",
            "dir.md/#top",
            "#h",
            "http:x.md",
            "C:x.md",
            "C:\\x.md",
        ] {
            assert!(
                matches!(link_target(bad, Some(doc)), LinkTarget::Unsupported(_)),
                "{bad}"
            );
        }
        // An unsaved Document has no folder to resolve against.
        assert!(matches!(
            link_target("b.md", None),
            LinkTarget::Unsupported(_)
        ));
        // Bad escapes are kept as written.
        assert_eq!(
            link_target("%zz%e9.md", Some(doc)),
            LinkTarget::File("/notes/%zz%e9.md".into())
        );
    }

    #[gpui_kit::test]
    fn reading_mode_reveals_no_syntax(cx: &mut TestAppContext) {
        let doc = "# Title\n\nsome **bold** text\n\n| a | **b** |\n|---|---|\n| 1 | 2 |\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            // The caret in the bold text and on the heading's line: Live
            // Preview reveals their syntax there.
            e.move_to(doc.find("old").unwrap(), false, false);
            assert_eq!(e.line_view(2).display, "some **bold** text");
            let away = e.line_view(0);
            e.move_to(2, false, false);
            let near = e.line_view(0);
            assert_ne!(away, near);
            e.toggle_reading_mode();
            assert_eq!(e.live.mode, ViewMode::Reading);
            e.move_to(2, false, false);
            assert_eq!(
                e.line_view(0),
                away,
                "the heading as if the caret were away"
            );
            e.move_to(doc.find("old").unwrap(), false, false);
            assert_eq!(e.line_view(2).display, "some bold text");
            // A selection across the table leaves it a grid, its cells'
            // syntax hidden.
            e.move_to(0, false, false);
            e.move_to(doc.len(), true, false);
            let v = e.line_view(4);
            assert!(v.table.is_some());
            assert_eq!(v.display, "| a | b |");
            // Back to Live Preview; Source Mode's toggle leaves either.
            e.toggle_reading_mode();
            assert_eq!(e.live.mode, ViewMode::Live);
            e.toggle_reading_mode();
            e.toggle_view_mode();
            assert_eq!(e.live.mode, ViewMode::Source);
            e.toggle_reading_mode();
            assert_eq!(e.live.mode, ViewMode::Reading);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn reading_mode_refuses_edits_but_copies(cx: &mut TestAppContext) {
        use markaround_syntax::commands::Command;
        cx.update(crate::bind_editor_keys);
        let doc = "one two\n\n- [ ] task\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            e.move_to(3, false, false);
            e.insert("!", true);
            e.toggle_reading_mode();
            assert!(
                e.a11y_snapshot().read_only,
                "AccessKit sees a read-only text"
            );
            e.move_to(0, false, false);
            e.move_to(3, true, false);
            e.insert("x", true);
            e.delete(false);
            e.run_command(Command::Bold);
            assert!(!e.insert_table(2, 2));
            assert_eq!(
                e.paste_text("a\tb\n1\t2\n", false),
                crate::structure::Outcome::Refused
            );
            let task = doc.find("[ ]").unwrap() + 1;
            assert!(!e.toggle_task(task..task + 3));
            e.move_to(doc.find('1').unwrap() + 1, false, false);
            assert_eq!(
                e.table_command(crate::structure::TableCommand::InsertRowBelow),
                crate::structure::Outcome::Refused
            );
            // Undo and Redo still work (ADR-0004: an Agent Edit may land
            // in Reading Mode), and nothing above was recorded.
            e.undo();
            assert_eq!(e.buffer.text(), doc);
            e.redo();
            assert_eq!(
                e.buffer.text(),
                "one! two\n\n- [ ] task\n\n| a | b |\n|---|---|\n| 1 | 2 |\n"
            );
            e.move_to(0, false, false);
            e.move_to(4, true, false);
        })
        .unwrap();
        let mut vcx = gpui_kit::VisualTestContext::from_window(w.into(), cx);
        w.update(&mut vcx, |e, window, cx| window.focus(&e.focus, cx))
            .unwrap();
        let m = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        vcx.simulate_keystrokes(&format!("{m}-c"));
        assert_eq!(
            vcx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("one!")
        );
        // Cut copies nothing and removes nothing; typing goes nowhere.
        vcx.simulate_keystrokes(&format!("{m}-x backspace enter"));
        vcx.simulate_input("typed");
        w.update(&mut vcx, |e, _, _| {
            assert!(e.buffer.text().starts_with("one! two\n"));
            e.toggle_reading_mode();
            e.undo();
            assert_eq!(e.buffer.text(), doc, "the history survives Reading Mode");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn focus_mode_lights_the_block_at_the_caret(cx: &mut TestAppContext) {
        let doc = "# Title\n\nfirst line\nsecond line\n\n- a\n- b\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            assert_eq!(e.focus_lines(), None, "off by default");
            e.toggle_focus_mode();
            e.move_to(doc.find("second").unwrap(), false, false);
            assert_eq!(e.focus_lines(), Some(2..4), "the whole paragraph");
            e.move_to(doc.find("- b").unwrap(), false, false);
            assert_eq!(e.focus_lines(), Some(5..7));
            // Between blocks, the caret's line alone.
            e.move_to(doc.find("\n\n- a").unwrap() + 1, false, false);
            assert_eq!(e.focus_lines(), Some(4..5));
            // Source Mode lights the lines around the caret too.
            e.toggle_view_mode();
            e.move_to(doc.find("first").unwrap(), false, false);
            assert_eq!(e.focus_lines(), Some(2..4));
            e.toggle_focus_mode();
            assert_eq!(e.focus_lines(), None);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn focus_lines_are_found_again_only_when_needed(cx: &mut TestAppContext) {
        let doc = "first\n\nsecond\nmore\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            e.toggle_focus_mode();
            e.move_to(doc.find("second").unwrap(), false, false);
            assert_eq!(e.focus_lines(), Some(2..4));
            // A frame with nothing changed reads the cache.
            let (key, _) = e.focus_cache.clone().unwrap();
            e.focus_cache = Some((key, Some(0..1)));
            assert_eq!(e.focus_lines(), Some(0..1));
            // An edit, a caret move or a View Mode change finds them again.
            e.insert("x\n\n", true);
            assert_eq!(e.focus_lines(), Some(4..6));
            e.move_to(0, false, false);
            assert_eq!(e.focus_lines(), Some(0..1));
            e.focus_cache = Some((e.focus_cache.clone().unwrap().0, Some(3..4)));
            e.toggle_reading_mode();
            assert_eq!(e.focus_lines(), Some(0..1));
        })
        .unwrap();
    }

    /// Split panes: a Source Mode view beside a Live Preview one of the
    /// same Document parses nothing of its own, and draws with uniform
    /// lines from the index the other keeps current.
    #[gpui_kit::test]
    fn a_source_view_beside_a_live_one_shares_the_index(cx: &mut TestAppContext) {
        let doc = "# T\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let w = editor(cx, doc);
        w.update(cx, |e, window, cx| {
            assert_consistent(e);
            let live = e.view_id();
            let source = e.add_view(window, cx);
            e.with_view(source, |e| e.set_view_mode(ViewMode::Source));
            assert!(matches!(e.live.pending, super::Pending::Clean));
            assert!(e.live.fresh, "nothing to parse again");
            // The Source Mode view is focused, and edits.
            assert!(e.make_resident(source));
            e.move_to(e.buffer.len_bytes(), false, false);
            e.insert("x", true);
            assert_eq!(e.geometry().height(0), LINE_H, "uniform in Source Mode");
            assert!(e.block_images().is_empty());
            assert!(matches!(e.live.pending, super::Pending::Clean));
            assert_eq!(e.live.tables.len(), 1, "kept for the Live Preview view");
            e.with_view(live, |e| {
                assert!(e.geometry().height(0) > LINE_H);
                assert!(matches!(e.live.pending, super::Pending::Clean));
                assert_consistent(e);
            });
            // The Live Preview view closes: Source Mode keeps nothing.
            assert!(e.remove_view(live));
            e.geometry();
            assert!(e.live.tables.is_empty());
            assert!(e.live.blocks.blocks().is_empty());
        })
        .unwrap();
    }

    /// Two views that draw a table differently (one selects across it, so
    /// it shows raw) each keep their own geometry rather than rebuilding
    /// the other's on every frame; an edit in either renews both.
    #[gpui_kit::test]
    fn each_view_keeps_its_own_geometry(cx: &mut TestAppContext) {
        let doc = "# T\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\ntext\n";
        let w = editor(cx, doc);
        w.update(cx, |e, window, cx| {
            let other = e.add_view(window, cx);
            e.move_to(0, false, false);
            e.move_to(e.buffer.len_bytes(), true, false);
            let geometry = |e: &mut Editor| {
                let mine = e.geometry_rc();
                let theirs = e.with_view(other, |e| e.geometry_rc()).unwrap();
                (mine, theirs)
            };
            let (a1, b1) = geometry(e);
            let (a2, b2) = geometry(e);
            assert!(std::rc::Rc::ptr_eq(&a1, &a2) && std::rc::Rc::ptr_eq(&b1, &b2));
            assert!(!std::rc::Rc::ptr_eq(&a1, &b1));
            assert_eq!(
                b1.height(3),
                super::TABLE_RULE_H,
                "a grid in the other view"
            );
            assert_eq!(a1.height(3), LINE_H, "raw text in this one");
            e.move_to(e.buffer.len_bytes(), false, false);
            e.insert("# H\n", true);
            let (a3, b3) = geometry(e);
            assert!(
                !std::rc::Rc::ptr_eq(&b2, &b3),
                "the parked view's is renewed"
            );
            assert!(b3.height(e.buffer.len_lines() - 2) > LINE_H);
            assert!(a3.height(e.buffer.len_lines() - 2) > LINE_H);
        })
        .unwrap();
    }

    /// A view that is not focused follows the edits made in the other: its
    /// caret and selection move with the text, through undo too.
    #[gpui_kit::test]
    fn a_parked_view_follows_edits_and_undo(cx: &mut TestAppContext) {
        let w = editor(cx, "one two\nthree\n");
        w.update(cx, |e, window, cx| {
            let other = e.add_view(window, cx);
            e.with_view(other, |e| {
                e.move_to(4, false, false);
                e.move_to(7, true, false);
            });
            e.move_to(0, false, false);
            e.insert("zero ", true);
            let sel = e.with_view(other, |e| (e.anchor, e.caret, e.selected_text()));
            assert_eq!(sel, Some((9, 12, "two".to_string())));
            assert_eq!(e.caret, 5, "the resident view's own caret");
            e.undo();
            let sel = e.with_view(other, |e| (e.anchor, e.caret));
            assert_eq!(sel, Some((4, 7)));
            // One Document: one undo history, one Dirty state.
            assert!(!e.buffer.is_dirty());
            assert_eq!(e.view_count(), 2);
        })
        .unwrap();
    }

    /// A parked view whose changes since are no longer known (more than
    /// the Buffer's change log holds) keeps only a caret near where it was,
    /// not a selection of text the user never chose.
    #[gpui_kit::test]
    fn a_parked_view_too_far_behind_loses_its_selection(cx: &mut TestAppContext) {
        let w = editor(cx, "one two\nthree\n");
        w.update(cx, |e, window, cx| {
            let other = e.add_view(window, cx);
            e.with_view(other, |e| {
                e.move_to(4, false, false);
                e.move_to(7, true, false);
            });
            e.move_to(0, false, false);
            for _ in 0..1000 {
                e.insert("x", true);
            }
            let sel = e.with_view(other, |e| (e.anchor, e.caret));
            assert_eq!(sel, Some((7, 7)));
        })
        .unwrap();
    }

    /// A parked view's caret that the other view's edit leaves on a grid
    /// table's delimiter row settles into a cell when the view comes back,
    /// so typing there edits a cell rather than breaking the table.
    #[gpui_kit::test]
    fn a_parked_caret_moved_onto_a_delimiter_row_settles_in_a_cell(cx: &mut TestAppContext) {
        let doc = "| a | b |\n|---|---|\n| 1 | 2 |\n\npara\n";
        let w = editor(cx, doc);
        w.update(cx, |e, window, cx| {
            let other = e.add_view(window, cx);
            let in_body = doc.find("| 1").unwrap() + 2;
            e.with_view(other, |e| e.move_to(in_body, false, false));
            // The other view, in Source Mode, rewrites the delimiter and
            // body rows as just a delimiter row: the parked caret maps to
            // the rewrite's start.
            e.set_view_mode(ViewMode::Source);
            let delim = doc.find("|---").unwrap();
            let end = doc.find("\n\npara").unwrap() + 1;
            e.move_to(delim, false, false);
            e.move_to(end, true, false);
            e.insert("|---|---|\n", true);
            assert_eq!(e.buffer.text(), "| a | b |\n|---|---|\n\npara\n");
            let caret = e.with_view(other, |e| {
                (e.caret, e.cell_cursor().map(|c| (c.row, c.col)))
            });
            assert_eq!(caret, Some((3, Some((0, 0)))), "in the header's first cell");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn reading_mode_and_back_parse_nothing_again(cx: &mut TestAppContext) {
        let doc = "# T\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            assert_consistent(e);
            assert!(matches!(e.live.pending, super::Pending::Clean));
            for _ in 0..2 {
                e.toggle_reading_mode();
                assert!(matches!(e.live.pending, super::Pending::Clean));
                assert!(e.live.fresh, "kept as it was");
                assert_eq!(e.live.tables.len(), 1);
                assert_consistent(e);
            }
            // From Source Mode, which keeps nothing to draw from, it is
            // all parsed again.
            e.toggle_view_mode();
            e.toggle_view_mode();
            assert!(matches!(e.live.pending, super::Pending::Full));
            assert_consistent(e);
        })
        .unwrap();
    }
}
