//! The Document as assistive technology sees it (PRD 4.7): its text,
//! caret and selection (v0.1), and the role of each block (v0.2), through
//! GPUI's AccessKit integration.
//!
//! The Editor's document area is a `MultilineTextInput` node. Below it is
//! a tree of block nodes from the parsed structure (ADR-0003): headings
//! with their level, paragraphs, lists and list items (a task item is
//! checked or not), block quotes, alerts (labelled with their kind), code
//! blocks, rules, and tables of rows and cells (row and column index; the
//! header row's cells are column headers). The leaves are synthetic
//! `TextRun` nodes holding the Document text as it is in the file, in both
//! View Modes (not as Live Preview draws it), each run inside the
//! innermost block around it. AccessKit finds a text input's runs among
//! all its descendants, in tree order, so the text, caret and selection
//! read as they did with flat runs. The keyboard focus stays on the
//! Editor element; the document node claims it as the active descendant,
//! so screen readers announce the text input and follow its selection. In
//! Live Preview, where a table is a grid of Cell Edits, a caret in a table
//! cell makes that cell the document's active descendant, so moving
//! between cells announces the cell.
//!
//! AccessKit counts positions in "characters" of a run, with each
//! character's UTF-8 length listed, and word starts stored as `u8`. So a
//! line is split into runs of at most `MAX_RUN_CHARS` characters and where
//! a block starts or ends, a line break (LF, CR or CRLF, as the Buffer
//! counts lines) is the single last character of its line's last run, and
//! a Document ending in a line break has a final empty run for the caret
//! to sit on. Runs of one line are linked with `next_on_line`, so a line
//! split into runs still reads as one line.
//!
//! Only a window of lines around the caret is exposed (as VS Code does),
//! so the cost per frame and per edit does not grow with the Document
//! (PRD section 3). The window moves in blocks of `WINDOW_BLOCK` lines as
//! the caret moves; the blocks are the top-level blocks of the block index
//! that reach into it, parsed again for what they contain and cut to the
//! window. The tree is built only while assistive technology is connected
//! and is cached on (`Buffer::revision`, window), so a frame without an
//! edit or a window move reuses it.

use gpui_kit::accesskit::{ListStyle, Node, NodeId, Role, TextPosition, TextSelection, Toggled};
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
    #[cfg(test)]
    pub(crate) fn new(text: &str, base: usize, at_end: bool) -> Self {
        Self::with_cuts(text, base, at_end, &[])
    }

    /// Like [`new`](Self::new), and a run also ends at each Document
    /// offset in `cuts` (ascending), where a block starts or ends, so
    /// every run lies in one block. A cut inside a line is a soft split,
    /// as at `MAX_RUN_CHARS`.
    pub(crate) fn with_cuts(text: &str, base: usize, at_end: bool, cuts: &[usize]) -> Self {
        let mut cuts = cuts.iter().copied().peekable();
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
            while cuts.next_if(|&c| c < base + i).is_some() {}
            let cut = cuts.peek().is_some_and(|&c| c == base + i);
            if cur.char_lens.len() == MAX_RUN_CHARS || (cut && !cur.char_lens.is_empty()) {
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

/// A child of a block, or of the document node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Child {
    Run(usize),
    Block(usize),
}

/// The window of the Document as a tree: blocks (from the parsed
/// structure, ADR-0003) holding the runs of their text. Every run lies in
/// the innermost block around it, or at the top for text between blocks
/// (blank lines), so reading the tree in order reads the runs in order:
/// AccessKit finds a text input's runs among all its descendants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocumentTree {
    pub runs: DocumentRuns,
    /// The blocks that reach into the window, in preorder; their ranges
    /// are cut to the window, and parents index into this list.
    pub blocks: Vec<TreeNode>,
    /// The document node's children.
    pub top: Vec<Child>,
    /// Each block's children, by block index.
    pub kids: Vec<Vec<Child>>,
}

pub(crate) use markaround_syntax::tree::Node as TreeNode;

impl DocumentTree {
    /// The window around `caret`, with the blocks of `index` (current with
    /// `buffer`) that reach into it.
    pub(crate) fn window(
        buffer: &markaround_text::Buffer,
        index: &markaround_syntax::BlockIndex,
        caret: usize,
    ) -> Self {
        let (start, end, at_end) = window_span(buffer, caret);
        let top = index.blocks();
        let a = top.partition_point(|b| b.range.end <= start);
        let b = top.partition_point(|b| b.range.start < end).max(a);
        let parsed = match (top.get(a), top.get(b.wrapping_sub(1)).filter(|_| b > a)) {
            (Some(f), Some(l)) => {
                // Parse from the start of the first block's line: an
                // indented block's range begins after its indent.
                let from = buffer.line_start(buffer.line_of(f.range.start));
                buffer
                    .slice(from..l.range.end)
                    .map(|t| markaround_syntax::tree::block_tree(&t, from))
                    .unwrap_or_default()
            }
            _ => vec![],
        };
        let text = buffer.slice(start..end).unwrap_or_default();
        Self::new(&text, start, at_end, parsed)
    }

    /// The tree of `text`, a span of whole lines at Document offset `base`
    /// (`at_end` if it ends the Document), with the parsed `blocks` around
    /// it (preorder, nested, as `block_tree` gives them).
    pub(crate) fn new(text: &str, base: usize, at_end: bool, blocks: Vec<TreeNode>) -> Self {
        let end = base + text.len();
        // Keep the blocks that reach into the span, cut to it. A block's
        // ancestors reach at least as far, so they are kept too.
        let mut map = vec![None; blocks.len()];
        let mut kept: Vec<TreeNode> = vec![];
        for (i, mut n) in blocks.into_iter().enumerate() {
            let inside = if n.range.is_empty() {
                (base..=end).contains(&n.range.start)
            } else {
                n.range.start < end && base < n.range.end
            };
            if !inside {
                continue;
            }
            n.range = n.range.start.clamp(base, end)..n.range.end.clamp(base, end);
            n.parent = n.parent.and_then(|p| map.get(p).copied().flatten());
            map[i] = Some(kept.len());
            kept.push(n);
        }
        let mut cuts: Vec<usize> = kept
            .iter()
            .flat_map(|n| [n.range.start, n.range.end])
            .collect();
        cuts.sort_unstable();
        cuts.dedup();
        let runs = DocumentRuns::with_cuts(text, base, at_end, &cuts);

        // Sweep the blocks and runs in Document order with the chain of
        // open blocks: a block opens under its parent, and a run goes to
        // the innermost open block that has not ended before it.
        let mut top = vec![];
        let mut kids = vec![vec![]; kept.len()];
        let mut open: Vec<usize> = vec![];
        let mut next = 0;
        let mut children = |parent: Option<usize>, c: Child| match parent {
            Some(p) => kids[p].push(c),
            None => top.push(c),
        };
        for (ri, run) in runs.runs.iter().enumerate() {
            while next < kept.len() && kept[next].range.start <= run.start {
                open_block(&kept, next, &mut open);
                children(kept[next].parent, Child::Block(next));
                next += 1;
            }
            while open.last().is_some_and(|&o| kept[o].range.end <= run.start) {
                open.pop();
            }
            children(open.last().copied(), Child::Run(ri));
        }
        // Blocks after the last run: empty ones at the very end.
        while next < kept.len() {
            children(kept[next].parent, Child::Block(next));
            next += 1;
        }
        Self {
            runs,
            blocks: kept,
            top,
            kids,
        }
    }

    /// The innermost table cell holding `offset` (its ends included).
    pub(crate) fn cell_at(&self, offset: usize) -> Option<usize> {
        self.blocks.iter().rposition(|n| {
            matches!(n.kind, NodeKind::TableCell { .. })
                && n.range.start <= offset
                && offset <= n.range.end
        })
    }
}

use markaround_syntax::tree::NodeKind;

/// Open block `i` on the chain of `open` blocks: under its parent.
fn open_block(blocks: &[TreeNode], i: usize, open: &mut Vec<usize>) {
    let parent = blocks[i].parent;
    while open.last().is_some_and(|&o| Some(o) != parent) {
        open.pop();
    }
    open.push(i);
}

/// The AccessKit node for a block, without its children.
pub(crate) fn block_node(n: &TreeNode) -> Node {
    use markaround_syntax::decorate::Alert;
    let node = Node::new;
    match &n.kind {
        NodeKind::Paragraph => node(Role::Paragraph),
        NodeKind::Heading(level) => {
            let mut h = node(Role::Heading);
            h.set_level(usize::from(*level));
            if let Some(l) = &n.label {
                h.set_label(l.trim().to_string());
            }
            h
        }
        NodeKind::BlockQuote => node(Role::Blockquote),
        NodeKind::Alert(kind) => {
            let mut a = node(Role::Note);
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
            let mut l = node(Role::List);
            l.set_list_style(if *ordered {
                ListStyle::Numeric
            } else {
                ListStyle::Disc
            });
            l
        }
        NodeKind::ListItem { checked } => {
            let mut i = node(Role::ListItem);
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
            let mut c = node(Role::Code);
            c.set_description("code block");
            if let Some(l) = language {
                c.set_label(l.clone());
            }
            c
        }
        NodeKind::Rule => node(Role::Splitter),
        // Raw HTML has no role of its own: its text reads in its parent.
        NodeKind::Html => node(Role::GenericContainer),
        NodeKind::Footnote => node(Role::DocFootnote),
        NodeKind::MathBlock => node(Role::Math),
        NodeKind::Table { rows, cols } => {
            let mut t = node(Role::Table);
            t.set_row_count(*rows);
            t.set_column_count(*cols);
            t
        }
        NodeKind::TableRow { row } => {
            let mut r = node(Role::Row);
            r.set_row_index(*row);
            r
        }
        NodeKind::TableCell { row, col } => {
            // GFM tables have one header row: its cells head their columns.
            let mut c = node(if *row == 0 {
                Role::ColumnHeader
            } else {
                Role::Cell
            });
            c.set_row_index(*row);
            c.set_column_index(*col);
            if let Some(l) = &n.label {
                c.set_label(l.trim().to_string());
            }
            c
        }
    }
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
    /// The `Buffer::revision` the tree was built from.
    pub revision: u64,
    pub tree: Rc<DocumentTree>,
    pub anchor: usize,
    pub caret: usize,
    pub read_only: bool,
    /// The caret's table cell is the active descendant (Live Preview,
    /// where a table is a grid of cells).
    pub cells: bool,
}

/// The synthetic node ids of the runs, by run index, as the last frame
/// built them, with the `Buffer::revision` of their text: AccessKit names
/// positions by node id, and ids from an older text mean nothing now.
pub(crate) type RunIds = Rc<std::cell::RefCell<(u64, Vec<NodeId>)>>;

impl Snapshot {
    /// Fill in the document node and its tree of blocks and runs.
    ///
    /// GPUI's builder adds every synthetic node as a child of the document
    /// node, so the nodes are pushed with their own children set, and the
    /// document's children are then replaced with the top of the tree.
    pub(crate) fn build(self, builder: &mut impl Sink, ids: &RunIds) {
        let tree = &self.tree;
        let runs = &tree.runs.runs;
        // Keyed by Document offset (and depth, for blocks starting
        // together), so a node keeps its id while the window moves.
        let out: Vec<NodeId> = runs
            .iter()
            .map(|r| builder.node_id((0, r.start, 0)))
            .collect();
        let mut depth = vec![0usize; tree.blocks.len()];
        for (i, b) in tree.blocks.iter().enumerate() {
            depth[i] = b.parent.map_or(0, |p| depth[p] + 1);
        }
        // GPUI refuses a duplicate id (and asserts in debug builds): a
        // block that shares its start and depth with another (only a
        // malformed tree could) is keyed by its index instead.
        let mut seen = std::collections::HashSet::new();
        let block_ids: Vec<NodeId> = tree
            .blocks
            .iter()
            .zip(&depth)
            .enumerate()
            .map(|(i, (b, &d))| {
                let key = (1, b.range.start, d);
                builder.node_id(if seen.insert(key) { key } else { (2, i, 0) })
            })
            .collect();
        let id_of = |c: &Child| match *c {
            Child::Run(i) => out[i],
            Child::Block(i) => block_ids[i],
        };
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
            let mut node = block_node(b);
            node.set_children(tree.kids[i].iter().map(id_of).collect::<Vec<_>>());
            builder.push(block_ids[i], node);
        }
        let cell = (self.cells)
            .then(|| tree.cell_at(self.caret))
            .flatten()
            .filter(|_| self.anchor == self.caret);
        let parent = builder.parent();
        parent.set_children(tree.top.iter().map(id_of).collect::<Vec<_>>());
        if self.read_only {
            parent.set_read_only();
        }
        if let Some(c) = cell {
            parent.set_active_descendant(block_ids[c]);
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
        *ids.borrow_mut() = (self.revision, out);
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
mod tests {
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

    /// The tree of a whole Document.
    fn tree(text: &str) -> DocumentTree {
        let b = markaround_text::Buffer::open(text.as_bytes()).unwrap();
        let index = markaround_syntax::BlockIndex::parse(text);
        DocumentTree::window(&b, &index, 0)
    }

    /// The tree as nested (kind, text) for reading in assertions: a block
    /// is its kind and children, a run its text.
    #[derive(Debug, PartialEq)]
    enum Shape {
        R(String),
        B(NodeKind, Vec<Shape>),
    }

    fn shape(t: &DocumentTree) -> Vec<Shape> {
        fn of(t: &DocumentTree, c: &[Child]) -> Vec<Shape> {
            c.iter()
                .map(|c| match *c {
                    Child::Run(i) => Shape::R(t.runs.runs[i].text.clone()),
                    Child::Block(i) => Shape::B(t.blocks[i].kind.clone(), of(t, &t.kids[i])),
                })
                .collect()
        }
        of(t, &t.top)
    }

    fn r(s: &str) -> Shape {
        Shape::R(s.into())
    }

    /// Every run appears once, in Document order, reading the tree in order.
    fn runs_in_tree_order(t: &DocumentTree) -> Vec<usize> {
        fn walk(t: &DocumentTree, c: &[Child], out: &mut Vec<usize>) {
            for c in c {
                match *c {
                    Child::Run(i) => out.push(i),
                    Child::Block(i) => walk(t, &t.kids[i], out),
                }
            }
        }
        let mut out = vec![];
        walk(t, &t.top, &mut out);
        out
    }

    #[test]
    fn runs_belong_to_their_blocks() {
        use NodeKind::*;
        let t = tree("# Title\n\nSome text\nmore\n\n## Sub\n");
        assert_eq!(
            shape(&t),
            [
                Shape::B(Heading(1), vec![r("# Title\n")]),
                r("\n"),
                Shape::B(Paragraph, vec![r("Some text\n"), r("more\n")]),
                r("\n"),
                Shape::B(Heading(2), vec![r("## Sub\n")]),
                r(""),
            ]
        );
        let labels: Vec<_> = t.blocks.iter().map(|b| b.label.clone()).collect();
        assert_eq!(labels, [Some("Title".into()), None, Some("Sub".into())]);
    }

    #[test]
    fn nested_lists_hold_their_items_and_task_state() {
        use NodeKind::*;
        let t = tree("- a\n  - [x] b\n- [ ] c");
        let item = |checked| ListItem { checked };
        assert_eq!(
            shape(&t),
            [Shape::B(
                List { ordered: false },
                vec![
                    Shape::B(
                        item(None),
                        vec![
                            r("- a\n"),
                            r("  "),
                            Shape::B(
                                List { ordered: false },
                                vec![Shape::B(item(Some(true)), vec![r("- [x] b\n")])]
                            ),
                        ]
                    ),
                    Shape::B(item(Some(false)), vec![r("- [ ] c")]),
                ]
            )]
        );
        // The indent before the nested list and the list's own line are
        // one line split in two: the runs are linked.
        assert_eq!(t.runs.on_line(1), (None, Some(2)));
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
    fn table_cells_hold_their_text_with_row_and_column() {
        use NodeKind::*;
        let text = "| a | b |\r\n|---|---|\r\n| 1 | 2 |\r\n";
        let t = tree(text);
        assert_eq!(t.blocks[0].kind, Table { rows: 2, cols: 2 });
        let table = block_node(&t.blocks[0]);
        assert_eq!(
            (table.row_count(), table.column_count()),
            (Some(2), Some(2))
        );
        // Each cell holds the run of its own text; pipes and padding stay
        // in the row, and the delimiter row in the table.
        let cell_text: Vec<_> = t
            .blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| matches!(b.kind, TableCell { .. }))
            .map(|(i, b)| {
                let n = block_node(b);
                let text: String = t.kids[i]
                    .iter()
                    .map(|c| match *c {
                        Child::Run(r) => t.runs.runs[r].text.clone(),
                        Child::Block(_) => panic!("a cell holds only runs"),
                    })
                    .collect();
                (n.role(), n.row_index(), n.column_index(), text)
            })
            .collect();
        let parsed = cell_text_of(text);
        let expect: Vec<_> = [
            (Role::ColumnHeader, 0, 0),
            (Role::ColumnHeader, 0, 1),
            (Role::Cell, 1, 0),
            (Role::Cell, 1, 1),
        ]
        .into_iter()
        .zip(parsed)
        .map(|((role, row, col), s)| (role, Some(row), Some(col), s))
        .collect();
        assert_eq!(cell_text, expect);
        assert!(cell_text.iter().all(|c| !c.3.contains('|')));
        assert!(t.top.iter().any(|c| matches!(c, Child::Block(0))));
        let delim = t.kids[0].iter().find_map(|c| match *c {
            Child::Run(r) => Some(t.runs.runs[r].text.as_str()),
            Child::Block(_) => None,
        });
        assert_eq!(delim, Some("|---|---|\r\n"));
        // The caret's cell, ends included.
        let one = text.find('1').unwrap();
        let c = t.cell_at(one).unwrap();
        assert_eq!(t.blocks[c].kind, TableCell { row: 1, col: 0 });
        assert_eq!(t.cell_at(one + 1), Some(c));
        assert_eq!(t.cell_at(0), None, "the leading pipe is in no cell");
    }

    /// The text of each cell as the tree cuts it, from the parser's ranges.
    fn cell_text_of(text: &str) -> Vec<String> {
        markaround_syntax::tree::block_tree(text, 0)
            .into_iter()
            .filter(|n| matches!(n.kind, NodeKind::TableCell { .. }))
            .map(|n| text.get(n.range).unwrap_or_default().to_string())
            .collect()
    }

    #[test]
    fn a_window_holds_only_the_blocks_reaching_into_it() {
        // A list of 2000 items: one top-level block around the window.
        let text: String = (0..2000).map(|i| format!("- item {i}\n")).collect();
        let b = markaround_text::Buffer::open(text.as_bytes()).unwrap();
        let index = markaround_syntax::BlockIndex::parse(&text);
        let caret = b.line_start(1000);
        let t = DocumentTree::window(&b, &index, caret);
        assert_eq!(t.runs.runs.len(), 1280);
        assert_eq!(t.top, [Child::Block(0)], "the list, cut to the window");
        assert_eq!(t.blocks.len(), 1 + 1280);
        assert_eq!(t.blocks[0].range, b.line_start(256)..b.line_start(1536));
        assert_eq!(runs_in_tree_order(&t), (0..1280).collect::<Vec<_>>());
        // Positions agree with the flat runs of the same window.
        let flat = DocumentRuns::window(&b, caret);
        let pos = |d: &DocumentRuns, o| d.position(o).map(|(r, i)| (d.runs[r].start, i));
        for o in [b.line_start(256), caret, caret + 3, b.line_end(1535)] {
            assert_eq!(pos(&t.runs, o), pos(&flat, o));
        }
    }

    /// A `Sink` that keeps the nodes, as GPUI's builder does: every pushed
    /// node is also made a child of the document node.
    struct TestSink {
        nodes: Vec<(NodeId, Node)>,
        parent: Node,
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

    /// The AccessKit tree a frame would send, as a screen reader's adapter
    /// reads it.
    fn accesskit_tree(
        text: &str,
        anchor: usize,
        caret: usize,
        cells: bool,
    ) -> accesskit_consumer::Tree {
        use gpui_kit::accesskit::{Tree, TreeId, TreeUpdate};
        let mut sink = TestSink {
            nodes: vec![],
            parent: Node::new(Role::MultilineTextInput),
        };
        let snapshot = Snapshot {
            revision: 1,
            tree: Rc::new(tree(text)),
            anchor,
            caret,
            read_only: false,
            cells,
        };
        snapshot.build(&mut sink, &RunIds::default());
        let mut root = Node::new(Role::Window);
        root.set_children(vec![DOC]);
        let mut nodes = vec![(ROOT, root), (DOC, sink.parent)];
        nodes.extend(sink.nodes);
        accesskit_consumer::Tree::new(
            TreeUpdate {
                nodes,
                tree: Some(Tree::new(ROOT)),
                tree_id: TreeId::ROOT,
                focus: DOC,
            },
            true,
        )
    }

    #[test]
    fn accesskit_reads_the_nested_runs_as_the_document_text() {
        let text = "# Héad\n\n- [x] dōne\n- todo\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let caret = text.find("todo").unwrap() + 2;
        let tree = accesskit_tree(text, caret - 4, caret, false);
        let state = tree.state();
        let doc = doc(state);
        assert!(doc.supports_text_ranges());
        assert_eq!(doc.document_range().text(), text);
        // The selection maps into the runs nested in the list item.
        let sel = doc.text_selection().unwrap();
        assert_eq!(sel.text(), "- to");
        let focus = doc.text_selection_focus().unwrap();
        let chars = text.get(..caret).unwrap().chars().count();
        assert_eq!(focus.to_global_usv_index(), chars);
        // A list's range takes the blank line after it.
        let roles: Vec<_> = doc.children().map(|c| c.role()).collect();
        assert_eq!(
            roles,
            [
                Role::Heading,
                Role::TextRun,
                Role::List,
                Role::Table,
                Role::TextRun,
            ]
        );
        let heading = doc.children().next().unwrap();
        assert_eq!(heading.level(), Some(1));
        assert_eq!(heading.label().as_deref(), Some("Héad"));
        let items: Vec<_> = doc
            .children()
            .nth(2)
            .unwrap()
            .children()
            .map(|i| i.toggled())
            .collect();
        assert_eq!(items, [Some(Toggled::True), None]);
        // Without Live Preview's cells, focus stays on the document.
        assert_eq!(focused(state), Some(DOC));
    }

    #[test]
    fn the_carets_table_cell_is_the_active_descendant() {
        let text = "| a | b |\n|---|---|\n| 1 | 2 |\n";
        let caret = text.find('2').unwrap();
        let tree = accesskit_tree(text, caret, caret, true);
        let state = tree.state();
        let focus = state.focus().unwrap();
        assert_eq!(focus.role(), Role::Cell);
        assert_eq!(
            (focus.data().row_index(), focus.data().column_index()),
            (Some(1), Some(1))
        );
        assert_eq!(focus.label().as_deref(), Some("2"));
        // The caret is still in the document's text.
        let doc = doc(state);
        let at = doc.text_selection_focus().unwrap().to_global_usv_index();
        assert_eq!(at, caret);
        // A selection, or a caret outside any cell, leaves focus alone.
        let tree = accesskit_tree(text, caret - 1, caret, true);
        assert_eq!(focused(tree.state()), Some(DOC));
        let tree = accesskit_tree(text, 0, 0, true);
        assert_eq!(focused(tree.state()), Some(DOC));
    }

    /// The document node: the window's only child.
    fn doc(state: &accesskit_consumer::TreeState) -> accesskit_consumer::Node<'_> {
        state.root().children().next().unwrap()
    }

    /// The local id of the node AccessKit reports as focused.
    fn focused(state: &accesskit_consumer::TreeState) -> Option<NodeId> {
        state.focus().map(|f| f.locate().0)
    }

    proptest! {
        #[test]
        fn the_tree_reads_every_run_once_in_order_inside_its_block(
            s in "([-*>#|` x\\[\\]1.!:$aé]|\r\n|\n){0,300}",
        ) {
            let t = tree(&s);
            let n = t.runs.runs.len();
            prop_assert_eq!(runs_in_tree_order(&t), (0..n).collect::<Vec<_>>());
            prop_assert_eq!(joined(&t.runs), s.clone());
            for (i, b) in t.blocks.iter().enumerate() {
                for c in &t.kids[i] {
                    let (lo, hi) = match *c {
                        Child::Run(r) => (t.runs.runs[r].start, t.runs.runs[r].end()),
                        Child::Block(k) => (t.blocks[k].range.start, t.blocks[k].range.end),
                    };
                    prop_assert!(b.range.start <= lo && hi <= b.range.end, "{:?} outside {:?}", c, b);
                }
            }
        }
    }

    proptest! {
        #[test]
        fn runs_cover_the_document_and_positions_round_trip(
            s in "(\\PC|\r\n|\n|\r| ){0,600}",
            cuts in prop::collection::vec(0usize..700, 0..12),
        ) {
            // Block boundaries are character boundaries, never inside a CRLF.
            let mut cuts: Vec<usize> = cuts
                .into_iter()
                .filter(|&c| s.is_char_boundary(c) && !(s.get(..c).is_some_and(|p| p.ends_with('\r')) && s.get(c..).is_some_and(|r| r.starts_with('\n'))))
                .collect();
            cuts.sort_unstable();
            cuts.dedup();
            let d = DocumentRuns::with_cuts(&s, 0, true, &cuts);
            for &c in &cuts {
                prop_assert!(c == s.len() || d.runs.iter().any(|r| r.start == c), "no run at cut {}", c);
            }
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
