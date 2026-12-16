//! The Document as assistive technology sees it (PRD 4.7): its text,
//! caret and selection (v0.1), and the role of each block (v0.2), through
//! GPUI's AccessKit integration.
//!
//! The Editor's document area is a `MultilineTextInput` node. Its
//! synthetic children are, in order:
//!
//! - `TextRun` nodes holding the window's text as it is in the file, in
//!   both View Modes (not as Live Preview draws it). They are direct
//!   children of the text input, as v0.1 had them: the Windows and macOS
//!   adapters announce a text change on a run's immediate parent only,
//!   and only when that parent is a text input.
//! - The blocks of the parsed structure (ADR-0003) as a tree of their own,
//!   with no runs inside: headings with their level, paragraphs, lists and
//!   list items (a task item is checked or not), block quotes, alerts
//!   (named by their kind), code blocks, rules, and tables of rows and
//!   cells (row and column index; the header row's cells are column
//!   headers). Headings, cells, paragraphs and list items are named by
//!   their plain text, cut to `LABEL_MAX` characters: a name says which
//!   block it is when navigating by structure, and the whole text is in
//!   the runs. AccessKit reads a text input's text from the runs among
//!   its descendants, so the blocks add nothing to it.
//! - A polite live region (`Role::Status`). In Live Preview, where a
//!   table is a grid of Cell Edits, it names the caret's cell (its text,
//!   column header and position) each time the caret enters a cell.
//!
//! The keyboard focus stays on the Editor element; the document node
//! claims it as the active descendant and keeps it, also in a table:
//! caret and text events are sent only for the focused text input.
//!
//! AccessKit counts positions in "characters" of a run, with each
//! character's UTF-8 length listed, and word starts stored as `u8`. So a
//! line is split into runs of at most `MAX_RUN_CHARS` characters, a line
//! break (LF, CR or CRLF, as the Buffer counts lines) is the single last
//! character of its line's last run, and a Document ending in a line
//! break has a final empty run for the caret to sit on. Runs of one line
//! are linked with `next_on_line`, so a line split into runs still reads
//! as one line. Runs and blocks are keyed by line, not offset, so typing
//! in a line keeps every other node's id.
//!
//! Only a window of lines around the caret is exposed (as VS Code does),
//! so the cost per frame and per edit does not grow with the Document
//! (PRD section 3). The window moves in blocks of `WINDOW_BLOCK` lines as
//! the caret moves; the blocks are the top-level blocks of the block index
//! that reach into it, parsed again for what they contain and cut to the
//! window. A top-level block starting far before the window (a long list
//! or table) is parsed from the window start only (a table with its
//! header). The tree is built only while assistive technology is
//! connected and is cached on (`Buffer::revision`, window), so a frame
//! without an edit or a window move reuses it.

use gpui_kit::accesskit::{
    ListStyle, Live, Node, NodeId, Role, TextPosition, TextSelection, Toggled,
};
use std::rc::Rc;

/// The most characters in one run: AccessKit's word starts are `u8`.
pub(crate) const MAX_RUN_CHARS: usize = 255;

/// The exposed window moves in blocks of this many lines: it holds the
/// caret's block and two blocks on each side.
pub(crate) const WINDOW_BLOCK: usize = 256;

/// A piece of one line of the Document, as one AccessKit `TextRun`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Run {
    /// Byte offset of the run in the Document.
    pub start: usize,
    pub text: String,
    /// Each character's length in bytes (a CRLF is one character).
    pub char_lens: Vec<u8>,
    /// The characters that start a word.
    pub word_starts: Vec<u8>,
}

impl Run {
    fn end(&self) -> usize {
        self.start + self.text.len()
    }

    /// True if the run ends its line with a line break.
    fn ends_line(&self) -> bool {
        self.text.ends_with(['\n', '\r'])
    }
}

/// A span of whole lines of the Document split into runs. Every byte of
/// the span belongs to exactly one run, in order, and there is always at
/// least one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocumentRuns {
    pub runs: Vec<Run>,
    /// The span reaches the end of the Document.
    at_end: bool,
}

fn class(c: char) -> u8 {
    if c.is_alphanumeric() || c == '_' {
        0
    } else if c.is_whitespace() {
        1
    } else {
        2
    }
}

impl DocumentRuns {
    /// The window of lines around `caret` (any offset; it is clamped),
    /// without blocks.
    #[cfg(test)]
    pub(crate) fn window(buffer: &markaround_text::Buffer, caret: usize) -> Self {
        let (start, end, at_end) = window_span(buffer, caret);
        // Line starts are char boundaries, so the slice is always there.
        let text = buffer.slice(start..end).unwrap_or_default();
        Self::new(&text, start, at_end)
    }

    /// Runs for `text`, a span of whole lines starting at Document offset
    /// `base`; `at_end` if the span ends the Document.
    pub(crate) fn new(text: &str, base: usize, at_end: bool) -> Self {
        let mut runs = vec![];
        let mut cur = Run {
            start: base,
            text: String::new(),
            char_lens: vec![],
            word_starts: vec![],
        };
        let mut prev: Option<char> = None;
        let mut chars = text.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if cur.char_lens.len() == MAX_RUN_CHARS {
                let start = base + i;
                runs.push(std::mem::replace(
                    &mut cur,
                    Run {
                        start,
                        text: String::new(),
                        char_lens: vec![],
                        word_starts: vec![],
                    },
                ));
            }
            let mut len = c.len_utf8();
            if c == '\r' && chars.peek().map(|&(_, n)| n) == Some('\n') {
                chars.next();
                len += 1;
            }
            // A word starts where the kind of character changes, except
            // that whitespace joins the word before it.
            let starts_word = match prev {
                None => true,
                Some(p) => class(c) != 1 && class(c) != class(p),
            };
            if starts_word {
                // Below MAX_RUN_CHARS, so it fits in a u8.
                cur.word_starts
                    .push(u8::try_from(cur.char_lens.len()).unwrap_or(u8::MAX));
            }
            cur.text.push_str(text.get(i..i + len).unwrap_or_default());
            cur.char_lens.push(len as u8);
            prev = Some(c);
            if c == '\n' || c == '\r' {
                // The line break ends the line's last run.
                let start = base + i + len;
                runs.push(std::mem::replace(
                    &mut cur,
                    Run {
                        start,
                        text: String::new(),
                        char_lens: vec![],
                        word_starts: vec![],
                    },
                ));
                prev = None;
            }
        }
        // The last line: possibly empty, after a final line break or in an
        // empty Document, where the caret can still sit. A span ending
        // inside the Document ends with a line break, so has nothing left.
        if at_end || !cur.text.is_empty() || runs.is_empty() {
            runs.push(cur);
        }
        Self { runs, at_end }
    }

    /// The AccessKit position of Document byte `offset`: the run holding it
    /// and the index of the character starting there. `None` unless
    /// `offset` is a character boundary within the Document. A caret at
    /// the end of a line sits on its line break.
    pub(crate) fn position(&self, offset: usize) -> Option<(usize, usize)> {
        // The last run starting at or before `offset`.
        let ix = self
            .runs
            .partition_point(|r| r.start <= offset)
            .checked_sub(1)?;
        let run = self.runs.get(ix)?;
        if offset > run.end() {
            return None;
        }
        let mut at = run.start;
        for (n, &len) in run.char_lens.iter().enumerate() {
            if at == offset {
                return Some((ix, n));
            }
            at += len as usize;
            if at > offset {
                return None; // inside a character
            }
        }
        // The end of the run: only the end of the Document has no run
        // after it to hold the position.
        (at == offset && !run.ends_line() && ix + 1 == self.runs.len() && self.at_end)
            .then_some((ix, run.char_lens.len()))
    }

    /// The Document byte offset of AccessKit position (`run`, `index`), or
    /// `None` if there is no such position. Assistive technology sends
    /// these, so they are checked, not trusted. The end of a run is a
    /// position too (AccessKit's line and word ends use it): past a line
    /// break it is the next line's start.
    pub(crate) fn offset(&self, run: usize, index: usize) -> Option<usize> {
        let r = self.runs.get(run)?;
        if index > r.char_lens.len() {
            return None;
        }
        let off = r.start
            + r.char_lens
                .get(..index)?
                .iter()
                .map(|&l| l as usize)
                .sum::<usize>();
        Some(off)
    }

    /// The runs before and after run `i` on the same line, if any: a line
    /// split into several runs must read as one line.
    pub(crate) fn on_line(&self, i: usize) -> (Option<usize>, Option<usize>) {
        let continues = |j: usize| self.runs.get(j).is_some_and(|r| !r.ends_line());
        let prev = (i > 0 && continues(i - 1)).then(|| i - 1);
        let next = (continues(i) && i + 1 < self.runs.len()).then_some(i + 1);
        (prev, next)
    }

    /// The selection, as (anchor, focus) run positions.
    pub(crate) fn selection(
        &self,
        anchor: usize,
        caret: usize,
    ) -> Option<((usize, usize), (usize, usize))> {
        Some((self.position(anchor)?, self.position(caret)?))
    }
}

/// The lines `first..last` exposed around `caret`.
pub(crate) fn window_lines(buffer: &markaround_text::Buffer, caret: usize) -> (usize, usize) {
    let line = buffer.line_of(caret.min(buffer.len_bytes()));
    let first = (line / WINDOW_BLOCK).saturating_sub(2) * WINDOW_BLOCK;
    let last = (first + 5 * WINDOW_BLOCK).min(buffer.len_lines());
    (first, last)
}

/// The Document span `start..end` of the window of lines around `caret`,
/// and whether it reaches the end of the Document.
fn window_span(buffer: &markaround_text::Buffer, caret: usize) -> (usize, usize, bool) {
    let (first, last) = window_lines(buffer, caret);
    let start = buffer.line_start(first);
    let at_end = last >= buffer.len_lines();
    let end = if at_end {
        buffer.len_bytes()
    } else {
        buffer.line_start(last)
    };
    (start, end, at_end)
}

/// The window of the Document for assistive technology: its text as runs,
/// and the blocks (from the parsed structure, ADR-0003) that reach into
/// it, cut to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocumentTree {
    pub runs: DocumentRuns,
    /// The Document line the first run starts.
    pub first_line: usize,
    /// The blocks in preorder; parents index into this list.
    pub blocks: Vec<TreeNode>,
    /// The top-level blocks, in Document order.
    pub top: Vec<usize>,
    /// Each block's child blocks, in Document order.
    pub kids: Vec<Vec<usize>>,
    /// How many bytes were parsed to build it: about the window's size,
    /// however long the blocks around it are.
    pub parsed: usize,
}

pub(crate) use markaround_syntax::tree::Node as TreeNode;
use markaround_syntax::tree::{block_tree, NodeKind};
use markaround_syntax::BlockKind;

/// A top-level block starting at least this many lines before the window
/// is parsed from the window start, not from its own.
const FAR: usize = WINDOW_BLOCK;

/// The end of the line holding the end `o` of a block, past its line
/// break: a block's range may stop before its last line's break.
fn through_line_end(buffer: &markaround_text::Buffer, o: usize) -> usize {
    let line = buffer.line_of(o);
    if buffer.line_start(line) == o {
        o
    } else if line + 1 < buffer.len_lines() {
        buffer.line_start(line + 1)
    } else {
        buffer.len_bytes()
    }
}

/// Append `nodes` (as `block_tree` gives them) to `blocks`.
fn append(blocks: &mut Vec<TreeNode>, nodes: Vec<TreeNode>) {
    let at = blocks.len();
    blocks.extend(nodes.into_iter().map(|mut n| {
        n.parent = n.parent.map(|p| p + at);
        n
    }));
}

impl DocumentTree {
    /// The window around `caret`, with the blocks of `index` (current with
    /// `buffer`) that reach into it.
    pub(crate) fn window(
        buffer: &markaround_text::Buffer,
        index: &markaround_syntax::BlockIndex,
        caret: usize,
    ) -> Self {
        let (first, _) = window_lines(buffer, caret);
        let (start, end, at_end) = window_span(buffer, caret);
        let top = index.blocks();
        let a = top.partition_point(|b| b.range.end <= start);
        let b = top.partition_point(|b| b.range.start < end).max(a);
        let mut blocks = vec![];
        let mut parsed = 0;
        let mut from = a;
        if let Some(f) = top.get(a).filter(|_| b > a) {
            let line = buffer.line_of(f.range.start);
            if line + FAR <= first {
                parsed += far_block(buffer, f, line, first, end, &mut blocks);
                from = a + 1;
            }
        }
        // Front Matter, read whole from the index: the window may end
        // before its closing fence, and parsed cut short it is not one.
        if let Some(f) = top.get(from).filter(|_| from < b) {
            if let BlockKind::FrontMatter(kind) = f.kind {
                blocks.push(TreeNode {
                    kind: NodeKind::FrontMatter(kind),
                    range: f.range.clone(),
                    parent: None,
                    label: None,
                });
                from += 1;
            }
        }
        if from < b {
            // From the start of the first block's line (an indented
            // block's range begins after its indent) to the end of the
            // last one's, or the window's.
            let lo = buffer.line_start(buffer.line_of(top[from].range.start));
            let hi = through_line_end(buffer, top[b - 1].range.end).min(end);
            if let Some(t) = buffer.slice(lo..hi) {
                parsed += t.len();
                append(&mut blocks, block_tree(&t, lo));
            }
        }
        let text = buffer.slice(start..end).unwrap_or_default();
        Self::new(&text, start, at_end, first, blocks, parsed)
    }

    /// The tree of `text`, a span of whole lines at Document offset `base`
    /// starting line `first_line` (`at_end` if it ends the Document), with
    /// the parsed `blocks` around it (preorder, nested, as `block_tree`
    /// gives them).
    pub(crate) fn new(
        text: &str,
        base: usize,
        at_end: bool,
        first_line: usize,
        blocks: Vec<TreeNode>,
        parsed: usize,
    ) -> Self {
        let end = base + text.len();
        // Keep the blocks that reach into the span, cut to it. A block's
        // ancestors reach at least as far, except around an empty block at
        // the edge (a missing cell of a row ending at the window start):
        // a block whose parent is not kept is not kept either.
        let mut map = vec![None; blocks.len()];
        let mut kept: Vec<TreeNode> = vec![];
        for (i, mut n) in blocks.into_iter().enumerate() {
            let inside = if n.range.is_empty() {
                (base..end).contains(&n.range.start) || at_end && n.range.start == end
            } else {
                n.range.start < end && base < n.range.end
            };
            let parent = match n.parent {
                Some(p) => match map.get(p).copied().flatten() {
                    Some(q) => Some(q),
                    None => continue,
                },
                None => None,
            };
            if !inside {
                continue;
            }
            n.range = n.range.start.clamp(base, end)..n.range.end.clamp(base, end);
            n.parent = parent;
            map[i] = Some(kept.len());
            kept.push(n);
        }
        let mut top = vec![];
        let mut kids = vec![vec![]; kept.len()];
        for (i, n) in kept.iter().enumerate() {
            match n.parent {
                Some(p) => kids[p].push(i),
                None => top.push(i),
            }
        }
        Self {
            runs: DocumentRuns::new(text, base, at_end),
            first_line,
            blocks: kept,
            top,
            kids,
            parsed,
        }
    }

    /// The Document line of each run.
    fn run_lines(&self) -> Vec<usize> {
        let mut line = self.first_line;
        self.runs
            .runs
            .iter()
            .map(|r| {
                let l = line;
                if r.ends_line() {
                    line += 1;
                }
                l
            })
            .collect()
    }
}

/// The blocks of top-level block `f`, starting on line `line`, far before
/// the window starting on line `first` (and ending at `end`), parsed from
/// the window start only; appended to `blocks`. Returns the bytes parsed.
///
/// A table is parsed as its header and delimiter rows followed by the
/// window's rows, and its rows are numbered as in the whole table. A list
/// or quote is parsed from the window start: its lines there read on
/// their own, except that an item's continuation reads as a paragraph.
/// Any other block is one node of its kind, as its first line tells.
fn far_block(
    buffer: &markaround_text::Buffer,
    f: &markaround_syntax::Block,
    line: usize,
    first: usize,
    end: usize,
    blocks: &mut Vec<TreeNode>,
) -> usize {
    let start = buffer.line_start(first);
    let block_end = through_line_end(buffer, f.range.end);
    let to = block_end.min(end);
    let slice = |r: std::ops::Range<usize>| buffer.slice(r).unwrap_or_default();
    let lead_start = buffer.line_start(line);
    let lead_text = slice(lead_start..buffer.line_start(line + 1));
    let lead = block_tree(&lead_text, lead_start)
        .into_iter()
        .next()
        .map(|n| n.kind);
    match f.kind {
        BlockKind::Table => {
            // The header and delimiter rows, then the window's rows: a
            // table's rows are its lines.
            let he = buffer.line_start(line + 2);
            let head = slice(lead_start..he);
            let text = head.clone() + &slice(start..to);
            let skipped = first - (line + 2);
            let rows = buffer.line_of(block_end.saturating_sub(1).max(f.range.start)) - line;
            let at = |o: usize, is_end: bool| {
                if o < head.len() || is_end && o == head.len() {
                    lead_start + o
                } else {
                    start + (o - head.len())
                }
            };
            let mut nodes = block_tree(&text, 0);
            for n in &mut nodes {
                let s = at(n.range.start, false);
                n.range = s..at(n.range.end, true).max(s);
                match &mut n.kind {
                    NodeKind::Table { rows: r, .. } => *r = rows,
                    NodeKind::TableRow { row } | NodeKind::TableCell { row, .. } if *row > 0 => {
                        *row += skipped;
                    }
                    _ => {}
                }
            }
            append(blocks, nodes);
            text.len()
        }
        BlockKind::List | BlockKind::BlockQuote | BlockKind::Alert => {
            let text = slice(start..to);
            let mut nodes = block_tree(&text, start);
            // The alert's marker is on its first line.
            if let Some(k @ NodeKind::Alert(_)) = lead {
                for n in nodes.iter_mut().filter(|n| n.parent.is_none()) {
                    if n.kind == NodeKind::BlockQuote {
                        n.kind = k.clone();
                    }
                }
            }
            append(blocks, nodes);
            text.len()
        }
        kind => {
            let kind = match (kind, lead) {
                (BlockKind::CodeBlock, Some(k @ NodeKind::CodeBlock { .. })) => k,
                (BlockKind::CodeBlock, _) => NodeKind::CodeBlock { language: None },
                (BlockKind::Paragraph, _) => NodeKind::Paragraph,
                (BlockKind::Heading(l), _) => NodeKind::Heading(l),
                (BlockKind::Rule, _) => NodeKind::Rule,
                (BlockKind::Footnote, _) => NodeKind::Footnote,
                (BlockKind::MathBlock, _) => NodeKind::MathBlock,
                (BlockKind::FrontMatter(k), _) => NodeKind::FrontMatter(k),
                _ => NodeKind::Html,
            };
            blocks.push(TreeNode {
                kind,
                range: lead_start..block_end,
                parent: None,
                label: None,
            });
            lead_text.len()
        }
    }
}

/// The name of a block, if it has text.
fn set_name(node: &mut Node, label: &Option<String>) {
    if let Some(l) = label.as_deref().filter(|l| !l.is_empty()) {
        node.set_label(l.to_string());
    }
}

/// The AccessKit node for a block, without its children.
pub(crate) fn block_node(n: &TreeNode) -> Node {
    use markaround_syntax::decorate::Alert;
    let mut node = match &n.kind {
        NodeKind::Paragraph => Node::new(Role::Paragraph),
        NodeKind::Heading(level) => {
            let mut h = Node::new(Role::Heading);
            h.set_level(usize::from(*level));
            h
        }
        NodeKind::BlockQuote => Node::new(Role::Blockquote),
        NodeKind::Alert(kind) => {
            let mut a = Node::new(Role::Note);
            a.set_label(match kind {
                Alert::Note => "Note",
                Alert::Tip => "Tip",
                Alert::Important => "Important",
                Alert::Warning => "Warning",
                Alert::Caution => "Caution",
            });
            a
        }
        NodeKind::List { ordered } => {
            let mut l = Node::new(Role::List);
            l.set_list_style(if *ordered {
                ListStyle::Numeric
            } else {
                ListStyle::Disc
            });
            l
        }
        NodeKind::ListItem { checked } => {
            let mut i = Node::new(Role::ListItem);
            match checked {
                Some(true) => i.set_toggled(Toggled::True),
                Some(false) => i.set_toggled(Toggled::False),
                None => {}
            }
            i
        }
        NodeKind::CodeBlock { language } => {
            // Not a role description: AT-SPI then reports an extended
            // role, whose name AccessKit's adapter does not give.
            let mut c = Node::new(Role::Code);
            c.set_description("code block");
            if let Some(l) = language {
                c.set_label(l.clone());
            }
            c
        }
        NodeKind::FrontMatter(kind) => {
            let mut c = Node::new(Role::Code);
            c.set_description("front matter");
            c.set_label(format!("Front matter ({})", kind.name()));
            c
        }
        NodeKind::Rule => Node::new(Role::Splitter),
        // Named by its alt text.
        NodeKind::Image => Node::new(Role::Image),
        // Raw HTML has no role of its own.
        NodeKind::Html => Node::new(Role::GenericContainer),
        NodeKind::Footnote => Node::new(Role::DocFootnote),
        NodeKind::MathBlock => Node::new(Role::Math),
        NodeKind::Table { rows, cols } => {
            let mut t = Node::new(Role::Table);
            t.set_row_count(*rows);
            t.set_column_count(*cols);
            t
        }
        NodeKind::TableRow { row } => {
            let mut r = Node::new(Role::Row);
            r.set_row_index(*row);
            r
        }
        NodeKind::TableCell { row, col } => {
            // GFM tables have one header row: its cells head their columns.
            let mut c = Node::new(if *row == 0 {
                Role::ColumnHeader
            } else {
                Role::Cell
            });
            c.set_row_index(*row);
            c.set_column_index(*col);
            c
        }
    };
    set_name(&mut node, &n.label);
    node
}

/// What the live region says when the caret enters cell (`row`, `col`)
/// of table `t`: the cell's text, its column header and its position.
/// Rows are counted without the header row.
pub(crate) fn cell_announcement(t: &markaround_table::Table, row: usize, col: usize) -> String {
    let text = |r: usize| {
        t.cell(r, col)
            .map(|s| markaround_syntax::tree::cell_text(&s))
            .filter(|s| !s.is_empty())
    };
    let cell = text(row).unwrap_or_else(|| "blank".into());
    let column = format!("column {} of {}", col + 1, t.cols());
    if row == 0 {
        return format!("{cell}, column header, {column}");
    }
    let header = text(0).map(|h| format!("{h}, ")).unwrap_or_default();
    format!(
        "{cell}, {header}{column}, row {} of {}",
        row,
        t.rows().saturating_sub(1)
    )
}

/// Where the document node's synthetic children go: GPUI's
/// `A11ySubtreeBuilder`, or a plain list in tests.
pub(crate) trait Sink {
    fn node_id(&self, key: (u8, usize, usize)) -> NodeId;
    fn push(&mut self, id: NodeId, node: Node);
    fn parent(&mut self) -> &mut Node;
}

impl Sink for gpui_kit::A11ySubtreeBuilder<'_> {
    fn node_id(&self, key: (u8, usize, usize)) -> NodeId {
        self.synthetic_node_id(key)
    }
    fn push(&mut self, id: NodeId, node: Node) {
        self.push_child(id, node);
    }
    fn parent(&mut self) -> &mut Node {
        self.parent_node()
    }
}

/// What the document node shows for one frame.
pub(crate) struct Snapshot {
    /// The Diagrams drawn as pictures: where, their names and sources.
    pub pictures: Vec<(std::ops::Range<usize>, String, String)>,
    /// The `Buffer::revision` the tree was built from.
    pub revision: u64,
    pub tree: Rc<DocumentTree>,
    pub anchor: usize,
    pub caret: usize,
    pub read_only: bool,
    /// What the live region says: the caret's table cell, as
    /// [`cell_announcement`] names it, or nothing outside a grid table.
    pub cell: Option<String>,
}

/// The synthetic node ids of the runs, by run index, as the last frame
/// built them, with the (`Buffer::revision`, first line) of their window:
/// AccessKit names positions by node id, and ids from another text or
/// window mean nothing now.
pub(crate) type RunIds = Rc<std::cell::RefCell<((u64, usize), Vec<NodeId>)>>;

impl Snapshot {
    /// Fill in the document node: its runs, its blocks and the live
    /// region.
    ///
    /// GPUI's builder adds every synthetic node as a child of the document
    /// node, so the blocks are pushed with their own children set, and the
    /// document's children are then replaced with the runs, the top-level
    /// blocks and the live region.
    pub(crate) fn build(self, builder: &mut impl Sink, ids: &RunIds) {
        let tree = &self.tree;
        let runs = &tree.runs.runs;
        // Keyed by line and place in the line, so typing in one line
        // keeps the ids of the others.
        let lines = tree.run_lines();
        let mut piece = 0;
        let out: Vec<NodeId> = runs
            .iter()
            .zip(&lines)
            .map(|(r, &line)| {
                let id = builder.node_id((0, line, piece));
                piece = if r.ends_line() { 0 } else { piece + 1 };
                id
            })
            .collect();
        // A block is keyed by the line it starts on, its depth, and how
        // many blocks of that depth start on that line before it (cells of
        // a row; empty missing cells share a start).
        let mut depth = vec![0usize; tree.blocks.len()];
        let mut nth = std::collections::HashMap::new();
        let mut seen = std::collections::HashSet::new();
        let block_ids: Vec<NodeId> = (0..tree.blocks.len())
            .map(|i| {
                let b = &tree.blocks[i];
                depth[i] = b.parent.map_or(0, |p| depth[p] + 1);
                let ri = runs
                    .partition_point(|r| r.start <= b.range.start)
                    .saturating_sub(1);
                let line = lines.get(ri).copied().unwrap_or(tree.first_line);
                let n = nth.entry((line, depth[i])).or_insert(0usize);
                let key = (1, line, depth[i] << 20 | *n);
                *n += 1;
                // GPUI refuses a duplicate id (and asserts in debug
                // builds): only an absurdly deep or wide line could repeat
                // a key, and is keyed by index instead.
                builder.node_id(if seen.insert(key) { key } else { (2, i, 0) })
            })
            .collect();
        for (i, run) in runs.iter().enumerate() {
            let mut node = Node::new(Role::TextRun);
            node.set_value(run.text.clone());
            node.set_character_lengths(run.char_lens.clone());
            node.set_word_starts(run.word_starts.clone());
            let (prev, next) = tree.runs.on_line(i);
            if let Some(p) = prev.and_then(|p| out.get(p)) {
                node.set_previous_on_line(*p);
            }
            if let Some(n) = next.and_then(|n| out.get(n)) {
                node.set_next_on_line(*n);
            }
            builder.push(out[i], node);
        }
        for (i, b) in tree.blocks.iter().enumerate() {
            let picture = self.pictures.iter().find(|(r, ..)| {
                matches!(b.kind, NodeKind::CodeBlock { .. })
                    && b.range.start < r.end
                    && r.start < b.range.end
            });
            let mut node = match picture {
                Some((_, name, source)) => {
                    let mut p = Node::new(Role::Image);
                    p.set_label(name.clone());
                    p.set_description(source.clone());
                    p
                }
                None => block_node(b),
            };
            node.set_children(
                tree.kids[i]
                    .iter()
                    .map(|&k| block_ids[k])
                    .collect::<Vec<_>>(),
            );
            builder.push(block_ids[i], node);
        }
        let live_id = builder.node_id((3, 0, 0));
        let mut live = Node::new(Role::Status);
        live.set_live(Live::Polite);
        if let Some(c) = &self.cell {
            // Windows and AT-SPI announce the name; macOS the value.
            live.set_label(c.clone());
            live.set_value(c.clone());
        }
        builder.push(live_id, live);
        let parent = builder.parent();
        let mut children = out.clone();
        children.extend(tree.top.iter().map(|&t| block_ids[t]));
        children.push(live_id);
        parent.set_children(children);
        if self.read_only {
            parent.set_read_only();
        }
        // An anchor outside the window shows as a caret.
        let sel = tree
            .runs
            .selection(self.anchor, self.caret)
            .or_else(|| tree.runs.selection(self.caret, self.caret));
        if let Some((a, f)) = sel {
            if let (Some(&an), Some(&fo)) = (out.get(a.0), out.get(f.0)) {
                parent.set_text_selection(TextSelection {
                    anchor: TextPosition {
                        node: an,
                        character_index: a.1,
                    },
                    focus: TextPosition {
                        node: fo,
                        character_index: f.1,
                    },
                });
            }
        }
        *ids.borrow_mut() = ((self.revision, tree.first_line), out);
    }
}

/// The (anchor, caret) Document offsets of a selection assistive
/// technology asks for, or `None` if it names a node or position that is
/// not in the runs it was built from.
pub(crate) fn requested_selection(
    runs: &DocumentRuns,
    ids: &[NodeId],
    sel: &TextSelection,
) -> Option<(usize, usize)> {
    let at = |p: &TextPosition| {
        let run = ids.iter().position(|&id| id == p.node)?;
        runs.offset(run, p.character_index)
    };
    Some((at(&sel.anchor)?, at(&sel.focus)?))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use markaround_syntax::tree::NodeKind;
    use proptest::prelude::*;

    impl DocumentRuns {
        fn full(text: &str) -> Self {
            Self::new(text, 0, true)
        }
    }

    fn joined(d: &DocumentRuns) -> String {
        d.runs.iter().map(|r| r.text.as_str()).collect()
    }

    #[test]
    fn lines_become_runs_ending_in_their_break() {
        let d = DocumentRuns::full("ab\r\ncd\nef");
        let texts: Vec<_> = d.runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["ab\r\n", "cd\n", "ef"]);
        // CRLF is one character of two bytes.
        assert_eq!(d.runs[0].char_lens, [1, 1, 2]);
        assert_eq!(d.runs[1].start, 4);
    }

    #[test]
    fn a_final_break_and_an_empty_document_leave_a_run_for_the_caret() {
        let d = DocumentRuns::full("a\n");
        assert_eq!(d.runs.len(), 2);
        assert_eq!(d.position(2), Some((1, 0)));
        let e = DocumentRuns::full("");
        assert_eq!(e.runs.len(), 1);
        assert_eq!(e.position(0), Some((0, 0)));
        assert_eq!(e.position(1), None);
    }

    #[test]
    fn a_caret_at_line_end_sits_on_the_break() {
        let d = DocumentRuns::full("ab\ncd");
        assert_eq!(d.position(2), Some((0, 2))); // before '\n'
        assert_eq!(d.position(3), Some((1, 0))); // start of "cd"
        assert_eq!(d.position(5), Some((1, 2))); // end of Document
                                                 // Found by the Neon review: AccessKit's line ends name the end of
                                                 // the run, past the break; that is the next line's start.
        assert_eq!(d.offset(0, 3), Some(3));
        assert_eq!(d.offset(1, 2), Some(5));
    }

    #[test]
    fn positions_inside_a_character_are_refused() {
        let d = DocumentRuns::full("é\r\nx");
        assert_eq!(d.position(1), None); // inside 'é'
        assert_eq!(d.position(3), None); // between \r and \n
        assert_eq!(d.position(2), Some((0, 1)));
        assert_eq!(d.offset(0, 9), None);
        assert_eq!(d.offset(7, 0), None);
    }

    #[test]
    fn long_lines_split_into_runs_of_at_most_255_characters() {
        let line = "word ".repeat(120); // 600 characters
        let d = DocumentRuns::full(&format!("{line}\nend"));
        assert!(d.runs.iter().all(|r| r.char_lens.len() <= MAX_RUN_CHARS));
        assert_eq!(d.runs.len(), 4);
        assert!(!d.runs[0].ends_line());
        // A soft split: the end of a run is the next run's start.
        assert_eq!(d.position(255), Some((1, 0)));
        assert_eq!(d.offset(0, 255), Some(255));
    }

    #[test]
    fn runs_of_one_line_are_linked_and_lines_are_not() {
        // Found by the Neon review: unlinked runs read as separate lines.
        let line = "x".repeat(300);
        let d = DocumentRuns::full(&format!("{line}\nab"));
        assert_eq!(d.runs.len(), 3);
        assert_eq!(d.on_line(0), (None, Some(1)));
        assert_eq!(d.on_line(1), (Some(0), None)); // ends with the break
        assert_eq!(d.on_line(2), (None, None));
    }

    #[test]
    fn only_a_window_of_lines_around_the_caret_is_exposed() {
        let text: String = (0..2000).map(|i| format!("line {i}\r\n")).collect();
        let b = markaround_text::Buffer::open(text.as_bytes()).unwrap();
        let full = DocumentRuns::full(&text);
        let caret = b.line_start(1000) + 2;
        let w = DocumentRuns::window(&b, caret);
        assert_eq!(window_lines(&b, caret), (256, 1536));
        assert_eq!(
            w.runs.len(),
            1280,
            "one run per line, no trailing empty run"
        );
        assert_eq!(w.runs[0].start, b.line_start(256));
        assert!(w.runs.last().unwrap().ends_line());
        // Inside the window, positions agree with the whole Document's;
        // outside it, there are none.
        let pos = |d: &DocumentRuns, o| d.position(o).map(|(r, i)| (d.runs[r].start, i));
        for o in [b.line_start(256), caret, b.line_end(1535)] {
            assert!(pos(&w, o).is_some());
            assert_eq!(pos(&w, o), pos(&full, o));
        }
        assert_eq!(w.position(b.line_start(255)), None);
        assert_eq!(w.position(b.line_start(1536)), None);
        // Near the end the window reaches the end, and the last line.
        let end = DocumentRuns::window(&b, b.len_bytes());
        assert_eq!(
            end.position(b.len_bytes()),
            full.position(b.len_bytes())
                .map(|(_, i)| (end.runs.len() - 1, i))
        );
        // A small Document is exposed whole.
        let small = markaround_text::Buffer::open(b"a\nb").unwrap();
        assert_eq!(DocumentRuns::window(&small, 0), DocumentRuns::full("a\nb"));
    }

    #[test]
    fn words_start_after_whitespace_and_at_a_change_of_kind() {
        let d = DocumentRuns::full("  **bold** text");
        // "  " is the line's leading word; then "**", "bold", "** ", "text".
        assert_eq!(d.runs[0].word_starts, [0, 2, 4, 8, 11]);
    }

    #[test]
    fn a_requested_selection_is_mapped_through_the_run_ids() {
        let d = DocumentRuns::full("ab\ncd");
        let ids = [NodeId(10), NodeId(11)];
        let pos = |node, character_index| TextPosition {
            node: NodeId(node),
            character_index,
        };
        let sel = |a, f| TextSelection {
            anchor: a,
            focus: f,
        };
        assert_eq!(
            requested_selection(&d, &ids, &sel(pos(10, 1), pos(11, 2))),
            Some((1, 5))
        );
        // An unknown node or a position past the run is refused.
        assert_eq!(
            requested_selection(&d, &ids, &sel(pos(99, 0), pos(11, 0))),
            None
        );
        assert_eq!(
            requested_selection(&d, &ids, &sel(pos(11, 3), pos(11, 0))),
            None
        );
    }

    /// The tree of a whole Document, with the caret at `caret`.
    fn tree_at(text: &str, caret: usize) -> DocumentTree {
        let b = markaround_text::Buffer::open(text.as_bytes()).unwrap();
        let index = markaround_syntax::BlockIndex::parse(text);
        DocumentTree::window(&b, &index, caret)
    }

    fn tree(text: &str) -> DocumentTree {
        tree_at(text, 0)
    }

    /// The blocks as nested kinds, for reading in assertions.
    #[derive(Debug, PartialEq)]
    struct Shape(NodeKind, Vec<Shape>);

    fn shape(t: &DocumentTree) -> Vec<Shape> {
        fn of(t: &DocumentTree, c: &[usize]) -> Vec<Shape> {
            c.iter()
                .map(|&i| Shape(t.blocks[i].kind.clone(), of(t, &t.kids[i])))
                .collect()
        }
        of(t, &t.top)
    }

    fn leaf(k: NodeKind) -> Shape {
        Shape(k, vec![])
    }

    /// The text of block `i` as its (cut) range has it.
    fn text_of<'a>(text: &'a str, t: &DocumentTree, i: usize) -> &'a str {
        text.get(t.blocks[i].range.clone()).unwrap()
    }

    #[test]
    fn the_runs_are_v0_1_s_and_the_blocks_stand_beside_them() {
        use NodeKind::*;
        let text = "# Title\n\nSome text\nmore\n\n## Sub\n";
        let t = tree(text);
        // Exactly the flat runs of v0.1: block edges cut no runs.
        assert_eq!(t.runs, DocumentRuns::full(text));
        assert_eq!(
            shape(&t),
            [leaf(Heading(1)), leaf(Paragraph), leaf(Heading(2))]
        );
        let labels: Vec<_> = t.blocks.iter().map(|b| b.label.clone()).collect();
        assert_eq!(
            labels,
            [
                Some("Title".into()),
                Some("Some text more".into()),
                Some("Sub".into())
            ]
        );
        // A block takes its whole lines, line breaks included.
        assert_eq!(text_of(text, &t, 0), "# Title\n");
        assert_eq!(text_of(text, &t, 1), "Some text\nmore\n");
    }

    #[test]
    fn nested_lists_hold_their_items_and_task_state() {
        use NodeKind::*;
        let t = tree("- a\n  - [x] b\n- [ ] c");
        let item = |checked| ListItem { checked };
        assert_eq!(
            shape(&t),
            [Shape(
                List { ordered: false },
                vec![
                    Shape(
                        item(None),
                        vec![Shape(List { ordered: false }, vec![leaf(item(Some(true)))])]
                    ),
                    leaf(item(Some(false))),
                ]
            )]
        );
        let names: Vec<_> = t
            .blocks
            .iter()
            .map(|b| block_node(b).label().map(String::from))
            .collect();
        assert_eq!(
            names,
            [
                None,
                Some("a".into()),
                None,
                Some("b".into()),
                Some("c".into())
            ]
        );
    }

    #[test]
    fn quotes_and_alerts_say_what_they_are() {
        use NodeKind::*;
        let t = tree("> [!TIP]\n> Try it\n\n> plain\n");
        let kinds: Vec<_> = t.blocks.iter().map(|b| b.kind.clone()).collect();
        assert_eq!(
            kinds,
            [
                Alert(markaround_syntax::decorate::Alert::Tip),
                Paragraph,
                BlockQuote,
                Paragraph,
            ]
        );
        let alert = block_node(&t.blocks[0]);
        assert_eq!(alert.role(), Role::Note);
        assert_eq!(alert.label(), Some("Tip"));
        assert_eq!(block_node(&t.blocks[2]).role(), Role::Blockquote);
        // Found under AT-SPI: a role description makes an extended role,
        // which AccessKit's Linux adapter cannot name.
        let code = tree("```rust\nx\n```\n");
        for n in t.blocks.iter().chain(&code.blocks).map(block_node) {
            assert_eq!(n.role_description(), None, "{:?}", n.role());
        }
    }

    #[test]
    fn front_matter_is_a_code_node_named_for_its_language() {
        use markaround_syntax::FrontMatterKind::{Toml, Yaml};
        let t = tree("---\na: 1\n---\n# H\n");
        assert_eq!(
            shape(&t),
            [
                Shape(NodeKind::FrontMatter(Yaml), vec![]),
                Shape(NodeKind::Heading(1), vec![])
            ]
        );
        let n = block_node(&t.blocks[0]);
        assert_eq!(n.role(), Role::Code);
        assert_eq!(n.label(), Some("Front matter (YAML)"));
        let t = tree("+++\na = 1\n+++\n");
        assert_eq!(
            block_node(&t.blocks[0]).label(),
            Some("Front matter (TOML)")
        );
        assert_eq!(t.blocks[0].kind, NodeKind::FrontMatter(Toml));
        // Longer than the window, with the caret at its start or far into
        // it: still one node, never a rule.
        let long = format!("---\n{}---\nend\n", "k: v\n".repeat(3 * WINDOW_BLOCK));
        for caret in [0, long.len() - 4] {
            let t = tree_at(&long, caret);
            assert_eq!(t.blocks[0].kind, NodeKind::FrontMatter(Yaml), "{caret}");
            assert!(t.blocks.iter().all(|b| b.kind != NodeKind::Rule));
        }
    }

    #[test]
    fn table_cells_have_row_column_and_text() {
        use NodeKind::*;
        let text = "| a | b |\r\n|---|---|\r\n| 1 | 2 |\r\n";
        let t = tree(text);
        assert_eq!(t.blocks[0].kind, Table { rows: 2, cols: 2 });
        let table = block_node(&t.blocks[0]);
        assert_eq!(
            (table.row_count(), table.column_count()),
            (Some(2), Some(2))
        );
        let cells: Vec<_> = t
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, TableCell { .. }))
            .map(|b| {
                let n = block_node(b);
                (
                    n.role(),
                    n.row_index(),
                    n.column_index(),
                    n.label().map(String::from),
                )
            })
            .collect();
        let cell = |role, row, col, l: &str| (role, Some(row), Some(col), Some(l.to_string()));
        assert_eq!(
            cells,
            [
                cell(Role::ColumnHeader, 0, 0, "a"),
                cell(Role::ColumnHeader, 0, 1, "b"),
                cell(Role::Cell, 1, 0, "1"),
                cell(Role::Cell, 1, 1, "2"),
            ]
        );
    }

    #[test]
    fn a_fenced_code_block_takes_its_closing_line_break() {
        // Found by the Neon review: at the end of the Document the closing
        // fence's line break was left out of the block.
        for text in ["```\nx\n```\n", "```\r\nx\r\n```\r\n", "a\n\n```\nx\n```"] {
            let t = tree(text);
            let code = *t.top.last().unwrap();
            assert!(matches!(t.blocks[code].kind, NodeKind::CodeBlock { .. }));
            assert_eq!(t.blocks[code].range.end, text.len(), "{text:?}");
        }
        // A code block running past the window ends at the window's end.
        let text = format!("```\n{}```\n", "x\n".repeat(3000));
        let t = tree(&text);
        assert_eq!(t.blocks[0].range.end, t.runs.runs.last().unwrap().end());
        assert_eq!(t.top, [0]);
    }

    #[test]
    fn a_window_holds_only_the_blocks_reaching_into_it() {
        // A list of 2000 items: one top-level block around the window.
        let text: String = (0..2000).map(|i| format!("- item {i}\n")).collect();
        let b = markaround_text::Buffer::open(text.as_bytes()).unwrap();
        let index = markaround_syntax::BlockIndex::parse(&text);
        let caret = b.line_start(1000);
        let t = DocumentTree::window(&b, &index, caret);
        assert_eq!(t.runs, DocumentRuns::window(&b, caret));
        assert_eq!(t.first_line, 256);
        assert_eq!(t.top, [0], "the list, cut to the window");
        assert_eq!(t.blocks.len(), 1 + 1280);
        assert_eq!(t.blocks[0].range, b.line_start(256)..b.line_start(1536));
        assert_eq!(t.blocks[1].label.as_deref(), Some("item 256"));
    }

    #[test]
    fn a_long_block_around_the_window_is_parsed_only_where_the_window_is() {
        // Found by the Neon review: a 50,000-line list or table was parsed
        // whole on every keystroke.
        let rows: String = (0..50_000).map(|i| format!("| {i} | x |\n")).collect();
        let table = format!("| n | v |\n|---|---|\n{rows}");
        let list: String = (0..50_000)
            .map(|i| format!("{}. item {i}\n", i + 1))
            .collect();
        let quote: String = (0..50_000).map(|i| format!("> line {i}\n")).collect();
        for text in [&table, &list, &quote] {
            let b = markaround_text::Buffer::open(text.as_bytes()).unwrap();
            let index = markaround_syntax::BlockIndex::parse(text);
            for line in [1000, 25_000, 49_990] {
                let caret = b.line_start(line);
                let t = DocumentTree::window(&b, &index, caret);
                let window: usize = t.runs.runs.iter().map(|r| r.text.len()).sum();
                assert!(
                    t.parsed <= window + 64,
                    "parsed {} for a window of {window}",
                    t.parsed
                );
                assert_eq!(t.runs, DocumentRuns::window(&b, caret));
                assert_eq!(t.top.len(), 1, "{:?}", t.blocks.first());
            }
        }
        // The table's rows are numbered as in the whole table, its header
        // is read from its first line, and it has all its rows.
        let b = markaround_text::Buffer::open(table.as_bytes()).unwrap();
        let index = markaround_syntax::BlockIndex::parse(&table);
        let line = 25_000;
        let t = DocumentTree::window(&b, &index, b.line_start(line));
        assert_eq!(
            t.blocks[0].kind,
            NodeKind::Table {
                rows: 50_001,
                cols: 2
            }
        );
        let start = b.line_start(t.first_line);
        let first_row = t
            .blocks
            .iter()
            .find(|n| matches!(n.kind, NodeKind::TableRow { .. }))
            .unwrap();
        assert_eq!(first_row.range.start, start, "the header is cut away");
        // Line L holds body row L - 1 (the delimiter row is line 1).
        assert_eq!(
            first_row.kind,
            NodeKind::TableRow {
                row: t.first_line - 1
            }
        );
        let cell = t
            .blocks
            .iter()
            .find(|n| {
                n.kind
                    == NodeKind::TableCell {
                        row: line - 1,
                        col: 0,
                    }
            })
            .unwrap();
        assert_eq!(cell.label.as_deref(), Some(&*format!("{}", line - 2)));
        assert_eq!(cell.range.start, b.line_start(line) + 1);
        // The list's items keep their number style.
        let b = markaround_text::Buffer::open(list.as_bytes()).unwrap();
        let index = markaround_syntax::BlockIndex::parse(&list);
        let t = DocumentTree::window(&b, &index, b.line_start(line));
        assert_eq!(t.blocks[0].kind, NodeKind::List { ordered: true });
    }

    #[test]
    fn a_ragged_table_across_the_window_start_keeps_a_sound_tree() {
        // Found by the Neon review: an empty missing cell at the window
        // start lost its clipped row and was shown at the top.
        for (nl, extra) in [
            ("\n", 0),
            ("\n", 1),
            ("\n", 2),
            ("\r\n", 0),
            ("\r\n", 1),
            ("\r\n", 2),
        ] {
            // The table starts on line 100 to 102; the window on line 256,
            // where a row of each shape ends in turn.
            let mut text = nl.repeat(extra);
            text += &(0..50).map(|i| format!("p{i}{nl}{nl}")).collect::<String>();
            text += &format!("| a | b | c |{nl}|---|---|---|{nl}");
            for i in 0..300 {
                text += match i % 3 {
                    0 => "| 1",
                    1 => "| 1 | 2",
                    _ => "| 1 | 2 | 3 |",
                };
                text += nl;
            }
            text += &(0..300)
                .map(|i| format!("{nl}q{i}{nl}"))
                .collect::<String>();
            let b = markaround_text::Buffer::open(text.as_bytes()).unwrap();
            let index = markaround_syntax::BlockIndex::parse(&text);
            for line in [800, 900] {
                let t = DocumentTree::window(&b, &index, b.line_start(line));
                assert_eq!(t.first_line, 256);
                assert!(matches!(t.blocks[0].kind, NodeKind::Table { .. }));
                assert_sound(&t);
                for (i, n) in t.blocks.iter().enumerate() {
                    let parent = n.parent.map(|p| &t.blocks[p].kind);
                    match n.kind {
                        NodeKind::TableCell { .. } => {
                            assert!(matches!(parent, Some(NodeKind::TableRow { .. })), "{i}")
                        }
                        NodeKind::TableRow { .. } => {
                            assert!(matches!(parent, Some(NodeKind::Table { .. })), "{i}")
                        }
                        _ => {}
                    }
                }
                let ids = nodes_of(&Snapshot::of(&t)).into_iter().map(|(id, _)| id);
                let mut seen = std::collections::HashSet::new();
                assert!(ids.into_iter().all(|id| seen.insert(id)), "duplicate ids");
            }
        }
    }

    /// The tree's invariants: its runs are the flat runs of its window,
    /// parents come first, a block lies inside its parent and the window,
    /// and siblings are in order.
    fn assert_sound(t: &DocumentTree) {
        let lo = t.runs.runs[0].start;
        let hi = t.runs.runs.last().unwrap().end();
        let mut last_end = vec![lo; t.blocks.len() + 1];
        for (i, n) in t.blocks.iter().enumerate() {
            assert!(lo <= n.range.start && n.range.start <= n.range.end && n.range.end <= hi);
            let slot = n.parent.unwrap_or(t.blocks.len());
            if let Some(p) = n.parent {
                assert!(p < i);
                assert!(t.blocks[p].range.start <= n.range.start);
                assert!(n.range.end <= t.blocks[p].range.end);
                assert!(t.kids[p].contains(&i));
            } else {
                assert!(t.top.contains(&i));
            }
            assert!(last_end[slot] <= n.range.start, "block {i} {n:?}");
            last_end[slot] = n.range.end;
        }
    }

    impl Snapshot {
        /// A frame of `t` with the caret at the window start.
        fn of(t: &DocumentTree) -> Self {
            let at = t.runs.runs[0].start;
            Snapshot {
                pictures: vec![],
                revision: 1,
                tree: Rc::new(t.clone()),
                anchor: at,
                caret: at,
                read_only: false,
                cell: None,
            }
        }
    }

    /// The nodes a frame pushes, with their ids.
    fn nodes_of(s: &Snapshot) -> Vec<(NodeId, Node)> {
        let s = Snapshot {
            pictures: vec![],
            tree: s.tree.clone(),
            cell: s.cell.clone(),
            ..*s
        };
        let mut sink = TestSink::default();
        s.build(&mut sink, &RunIds::default());
        sink.nodes
    }

    #[test]
    fn typing_in_a_line_keeps_the_ids_of_the_other_lines() {
        // Found by the Neon review: ids keyed by offset changed for every
        // block after the caret on each keystroke.
        let before = "# Title\n\n- a\n- b\n\n| a | b |\n|---|---|\n| 1 |  |\n";
        let after = before.replacen("Title", "Title, longer", 1);
        let ids = |text: &str| -> Vec<(NodeId, Role)> {
            nodes_of(&Snapshot::of(&tree(text)))
                .into_iter()
                .map(|(id, n)| (id, n.role()))
                .collect()
        };
        let (a, b) = (ids(before), ids(&after));
        assert_eq!(a.len(), b.len());
        // Only the edited line's run and heading change (in value, not id).
        assert_eq!(a, b);
        // Empty cells sharing a start still get ids of their own.
        let mut seen = std::collections::HashSet::new();
        assert!(a.iter().all(|(id, _)| seen.insert(*id)));
    }

    /// A `Sink` that keeps the nodes, as GPUI's builder does: every pushed
    /// node is also made a child of the document node.
    pub(crate) struct TestSink {
        pub nodes: Vec<(NodeId, Node)>,
        pub parent: Node,
    }

    impl Default for TestSink {
        fn default() -> Self {
            Self {
                nodes: vec![],
                parent: Node::new(Role::MultilineTextInput),
            }
        }
    }

    impl Sink for TestSink {
        fn node_id(&self, key: (u8, usize, usize)) -> NodeId {
            use std::hash::{Hash, Hasher};
            let mut h = std::hash::DefaultHasher::new();
            key.hash(&mut h);
            NodeId(h.finish() | 1 << 63)
        }
        fn push(&mut self, id: NodeId, node: Node) {
            self.parent.push_child(id);
            self.nodes.push((id, node));
        }
        fn parent(&mut self) -> &mut Node {
            &mut self.parent
        }
    }

    const ROOT: NodeId = NodeId(0);
    const DOC: NodeId = NodeId(1);

    /// The tree update a frame would send.
    fn update(s: Snapshot) -> gpui_kit::accesskit::TreeUpdate {
        use gpui_kit::accesskit::{TreeId, TreeInfo, TreeUpdate};
        let mut sink = TestSink::default();
        s.build(&mut sink, &RunIds::default());
        let mut root = Node::new(Role::Window);
        root.set_children(vec![DOC]);
        let mut nodes = vec![(ROOT, root), (DOC, sink.parent)];
        nodes.extend(sink.nodes);
        TreeUpdate {
            nodes,
            tree: Some(TreeInfo::new(ROOT)),
            tree_id: TreeId::ROOT,
            focus: DOC,
        }
    }

    fn snapshot(text: &str, anchor: usize, caret: usize, cell: Option<&str>) -> Snapshot {
        Snapshot {
            pictures: vec![],
            revision: 1,
            tree: Rc::new(tree_at(text, caret)),
            anchor,
            caret,
            read_only: false,
            cell: cell.map(String::from),
        }
    }

    /// The AccessKit tree a frame would send, as a screen reader's adapter
    /// reads it.
    fn accesskit_tree(text: &str, anchor: usize, caret: usize) -> accesskit_consumer::Tree {
        accesskit_consumer::Tree::new(update(snapshot(text, anchor, caret, None)), true)
    }

    /// The document node: the window's only child.
    fn doc(state: &accesskit_consumer::TreeState) -> accesskit_consumer::NodeRef<'_> {
        state.root().children().next().unwrap()
    }

    /// The local id of the node AccessKit reports as focused.
    fn focused(state: &accesskit_consumer::TreeState) -> Option<NodeId> {
        state.focus().map(|f| f.locate().0)
    }

    const DOCUMENT: &str = "# Héad\n\n- [x] dōne\n- todo\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";

    #[test]
    fn accesskit_reads_the_runs_as_the_text_and_the_blocks_as_structure() {
        use accesskit_consumer::common_filter;
        let text = DOCUMENT;
        let caret = text.find("todo").unwrap() + 2;
        let tree = accesskit_tree(text, caret - 4, caret);
        let state = tree.state();
        let doc = doc(state);
        assert!(doc.supports_text_ranges());
        assert_eq!(doc.document_range().text(), text);
        let sel = doc.text_selection().unwrap();
        assert_eq!(sel.text(), "- to");
        let focus = doc.text_selection_focus().unwrap();
        let chars = text.get(..caret).unwrap().chars().count();
        assert_eq!(focus.to_global_usv_index(), chars);
        // Every run's parent, as the platform adapters filter the tree, is
        // the text input: that is where Windows and macOS look to announce
        // a text change.
        let runs: Vec<_> = doc
            .children()
            .filter(|c| c.role() == Role::TextRun)
            .collect();
        assert_eq!(runs.len(), 9);
        for r in &runs {
            let p = r.filtered_parent(&common_filter).unwrap();
            assert_eq!(p.locate().0, DOC);
            assert!(p.supports_text_ranges());
        }
        // The platform sees the blocks and the live region as the text
        // input's children; the runs are hidden.
        let roles: Vec<_> = doc
            .filtered_children(&common_filter)
            .map(|c| c.role())
            .collect();
        assert_eq!(
            roles,
            [Role::Heading, Role::List, Role::Table, Role::Status]
        );
        let mut kids = doc.filtered_children(&common_filter);
        let heading = kids.next().unwrap();
        assert_eq!(heading.level(), Some(1));
        assert_eq!(heading.label().as_deref(), Some("Héad"));
        let items: Vec<_> = kids
            .next()
            .unwrap()
            .children()
            .map(|i| (i.toggled(), i.label()))
            .collect();
        assert_eq!(
            items,
            [
                (Some(Toggled::True), Some("dōne".into())),
                (None, Some("todo".into()))
            ]
        );
        let table = kids.next().unwrap();
        let cells: Vec<_> = table
            .children()
            .flat_map(|r| r.children())
            .map(|c| (c.role(), c.label()))
            .collect();
        assert_eq!(cells.len(), 4);
        assert_eq!(cells[3], (Role::Cell, Some("2".into())));
        assert_eq!(focused(state), Some(DOC));
    }

    /// Mirrors how the Windows and macOS adapters decide to announce a
    /// text change (`insert_text_change_if_needed`): a changed `TextRun`'s
    /// filtered parent, if it supports text ranges.
    #[derive(Default)]
    struct TextChanges(Vec<NodeId>);

    impl accesskit_consumer::TreeChangeHandler for TextChanges {
        fn node_added(&mut self, node: &accesskit_consumer::NodeRef) {
            self.changed(node);
        }
        fn node_updated(
            &mut self,
            old: &accesskit_consumer::NodeRef,
            new: &accesskit_consumer::NodeRef,
        ) {
            if old.value() != new.value() {
                self.changed(new);
            }
        }
        fn focus_moved(
            &mut self,
            _: Option<&accesskit_consumer::NodeRef>,
            _: Option<&accesskit_consumer::NodeRef>,
        ) {
        }
        fn node_removed(&mut self, node: &accesskit_consumer::NodeRef) {
            self.changed(node);
        }
    }

    impl TextChanges {
        fn changed(&mut self, node: &accesskit_consumer::NodeRef) {
            if node.role() != Role::TextRun {
                return;
            }
            let parent = node.filtered_parent(&accesskit_consumer::common_filter);
            if let Some(p) = parent.filter(|p| p.supports_text_ranges()) {
                self.0.push(p.locate().0);
            }
        }
    }

    #[test]
    fn typing_in_a_heading_an_item_or_a_cell_announces_a_text_change() {
        // Found by the Neon review: with runs inside blocks, no adapter
        // but AT-SPI saw a text change.
        for at in ["Héad", "todo", "2 |"] {
            let text = DOCUMENT;
            let o = text.find(at).unwrap() + 1;
            let edited = format!("{}X{}", text.get(..o).unwrap(), text.get(o..).unwrap());
            let mut tree = accesskit_consumer::Tree::new(update(snapshot(text, o, o, None)), true);
            let mut changes = TextChanges::default();
            tree.update_and_process_changes(
                update(snapshot(&edited, o + 1, o + 1, None)),
                &mut changes,
            );
            assert!(!changes.0.is_empty(), "{at}");
            assert!(changes.0.iter().all(|&p| p == DOC));
            assert_eq!(doc(tree.state()).document_range().text(), edited);
        }
    }

    #[test]
    fn the_live_region_names_the_cell_and_focus_stays_on_the_text() {
        // Found by the Neon review: making the cell the active descendant
        // took focus off the text input, and with it caret events.
        let text = DOCUMENT;
        let caret = text.find('2').unwrap();
        let say = "2, b, column 2 of 2, row 1 of 1";
        let tree =
            accesskit_consumer::Tree::new(update(snapshot(text, caret, caret, Some(say))), true);
        let state = tree.state();
        assert_eq!(focused(state), Some(DOC));
        let live = doc(state).children().last().unwrap();
        assert_eq!(live.role(), Role::Status);
        assert_eq!(live.live(), Live::Polite);
        assert_eq!(live.label().as_deref(), Some(say));
        assert_eq!(live.value().as_deref(), Some(say));
        let t = markaround_table::Table::parse("| a | b |\n|---|---|\n| 1 | 2 |\n").unwrap();
        assert_eq!(cell_announcement(&t, 1, 1), say);
        assert_eq!(
            cell_announcement(&t, 0, 0),
            "a, column header, column 1 of 2"
        );
        let t = markaround_table::Table::parse("| a | |\n|---|---|\n| **x** |\n").unwrap();
        assert_eq!(
            cell_announcement(&t, 1, 1),
            "blank, column 2 of 2, row 1 of 1"
        );
        assert_eq!(
            cell_announcement(&t, 1, 0),
            "x, a, column 1 of 2, row 1 of 1"
        );
    }

    proptest! {
        #[test]
        fn the_tree_keeps_the_flat_runs_and_nests_its_blocks(
            s in "([-*>#|` x\\[\\]1.!:$aé]|\r\n|\n){0,300}",
        ) {
            let t = tree(&s);
            prop_assert_eq!(&t.runs, &DocumentRuns::full(&s));
            assert_sound(&t);
            let ids = nodes_of(&Snapshot::of(&t)).into_iter().map(|(id, _)| id);
            let mut seen = std::collections::HashSet::new();
            for id in ids {
                prop_assert!(seen.insert(id));
            }
        }
    }
    proptest! {
        #[test]
        fn runs_cover_the_document_and_positions_round_trip(
            s in "(\\PC|\r\n|\n|\r| ){0,600}",
        ) {
            let d = DocumentRuns::full(&s);
            prop_assert_eq!(joined(&d), s.clone());
            let mut at = 0;
            for r in &d.runs {
                prop_assert_eq!(r.start, at);
                prop_assert!(r.char_lens.len() <= MAX_RUN_CHARS);
                prop_assert_eq!(r.char_lens.iter().map(|&l| l as usize).sum::<usize>(), r.text.len());
                prop_assert!(r.word_starts.windows(2).all(|w| w[0] < w[1]));
                at += r.text.len();
            }
            let b = markaround_text::Buffer::open(s.as_bytes()).unwrap();
            for off in 0..=s.len() {
                match d.position(off) {
                    Some((run, ix)) => {
                        prop_assert!(b.is_caret_boundary(off));
                        prop_assert_eq!(d.offset(run, ix), Some(off));
                    }
                    None => prop_assert!(!b.is_caret_boundary(off), "caret {} unmapped", off),
                }
            }
            // The runs' lines are the Buffer's lines.
            let breaks = d.runs.iter().filter(|r| r.ends_line()).count();
            prop_assert_eq!(breaks + 1, b.len_lines());
        }
    }
}
