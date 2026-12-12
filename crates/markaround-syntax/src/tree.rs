//! The nested block structure of a span of the Document (ADR-0003): what
//! a block is (heading level, list, task item, alert kind, table cell
//! position), where it is, and what it is inside of. The top-level
//! [`BlockIndex`](crate::BlockIndex) says where blocks start; this says
//! what they contain, for accessibility roles.
//!
//! Ranges are byte offsets into the Document. They are normalized so a
//! block lies inside its parent and after its previous sibling, which
//! pulldown-cmark's ranges almost always do anyway, and a block that ends
//! at a line end takes its line break, so a line is not split at its end.

use crate::decorate::Alert;
use crate::{dialect_options, front_matter, FrontMatterKind};
use pulldown_cmark::{BlockQuoteKind, CodeBlockKind, Event, Parser, Tag};
use std::ops::Range;

/// What a nested block is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    Paragraph,
    Heading(u8),
    BlockQuote,
    Alert(Alert),
    List {
        ordered: bool,
    },
    /// `checked` is `Some` for a task list item.
    ListItem {
        checked: Option<bool>,
    },
    /// The info string's first word, if any.
    CodeBlock {
        language: Option<String>,
    },
    Rule,
    Html,
    Footnote,
    MathBlock,
    /// The Document's Front Matter.
    FrontMatter(FrontMatterKind),
    /// `rows` counts the header row; the delimiter row is not a row.
    Table {
        rows: usize,
        cols: usize,
    },
    /// Row 0 is the header row.
    TableRow {
        row: usize,
    },
    /// A cell of row 0 is a column header.
    TableCell {
        row: usize,
        col: usize,
    },
    /// An image, inside the block holding it; named by its alt text,
    /// which is then not part of that block's name.
    Image,
}

/// One block, in preorder: a parent comes before its children, and
/// siblings come in Document order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub kind: NodeKind,
    pub range: Range<usize>,
    /// Index of the enclosing block in the same list.
    pub parent: Option<usize>,
    /// The plain text of a heading, table cell, paragraph, list item or image
    /// (no markers, no inline syntax, at most [`LABEL_MAX`] characters),
    /// which is what it is called. A list item's text is its own, not
    /// that of a list nested in it; a loose item's text is in its
    /// paragraphs.
    pub label: Option<String>,
}

/// The most characters of a label: a label names a block for navigation;
/// its whole text is in the Document.
pub const LABEL_MAX: usize = 200;

/// Kinds of block named by their text.
fn labelled(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Heading(_)
            | NodeKind::TableCell { .. }
            | NodeKind::Paragraph
            | NodeKind::ListItem { .. }
            | NodeKind::Image
    )
}

/// `<br>`, `<br/>` or `<br />`, in any case: a line break in a table cell.
fn is_br(html: &str) -> bool {
    let h = html.trim().to_ascii_lowercase();
    let inner = h
        .strip_prefix("<br")
        .and_then(|r| r.strip_suffix('>'))
        .map(|r| r.trim().trim_end_matches('/').trim());
    inner == Some("")
}

/// The plain text of the source of one table cell, as a cell's label.
pub fn cell_text(source: &str) -> String {
    let table = format!("| {source} |\n| - |\n");
    block_tree(&table, 0)
        .into_iter()
        .find(|n| matches!(n.kind, NodeKind::TableCell { .. }))
        .and_then(|n| n.label)
        .unwrap_or_default()
}

fn push_label(nodes: &mut [Node], open: &[Option<usize>], s: &str) {
    // The innermost open block that is named by its text.
    let Some(i) = open
        .iter()
        .rev()
        .flatten()
        .copied()
        .find(|&i| nodes[i].label.is_some())
    else {
        return;
    };
    if let Some(l) = nodes[i].label.as_mut() {
        // Enough bytes for LABEL_MAX characters and the hint of more.
        if l.len() <= 4 * LABEL_MAX + 4 {
            l.push_str(s);
        }
    }
}

/// Trim labels and cut them to `LABEL_MAX` characters; a paragraph or
/// item without text has none.
fn finish_labels(nodes: &mut [Node]) {
    for n in nodes {
        let Some(l) = n.label.take() else { continue };
        let words: Vec<&str> = l.split_whitespace().collect();
        let mut l = words.join(" ");
        if let Some((cut, _)) = l.char_indices().nth(LABEL_MAX) {
            l.truncate(cut);
            l.push('…');
        }
        let unnamed =
            l.is_empty() && matches!(n.kind, NodeKind::Paragraph | NodeKind::ListItem { .. });
        n.label = (!unnamed).then_some(l);
    }
}

/// The blocks of `text`, which must start at a top-level block boundary
/// (the start of a line where a top-level block starts, or the start of
/// the Document) and lies at Document offset `base`. At `base` 0 it starts
/// the Document, so it may start with Front Matter.
pub fn block_tree(text: &str, base: usize) -> Vec<Node> {
    let Some(fm) = front_matter(text).filter(|_| base == 0) else {
        return fragment_tree(text, base);
    };
    let end = fm.range.end;
    let mut nodes = vec![Node {
        kind: NodeKind::FrontMatter(fm.kind),
        range: fm.range,
        parent: None,
        label: None,
    }];
    nodes.extend(
        fragment_tree(text.get(end..).unwrap_or_default(), end)
            .into_iter()
            .map(|mut n| {
                n.parent = n.parent.map(|p| p + 1);
                n
            }),
    );
    nodes
}

fn fragment_tree(text: &str, base: usize) -> Vec<Node> {
    let mut nodes: Vec<Node> = vec![];
    // The open tags: the block node they opened, if any (inline tags
    // open none).
    let mut open: Vec<Option<usize>> = vec![];
    // Cells seen so far in the open table row.
    let mut cells_in_row = 0;
    let parent_of = |open: &[Option<usize>]| open.iter().rev().find_map(|o| *o);
    for (ev, r) in Parser::new_ext(text, dialect_options()).into_offset_iter() {
        let range = base + r.start..base + r.end;
        match ev {
            Event::Start(tag) => {
                let parent = parent_of(&open);
                let kind = match &tag {
                    Tag::Paragraph => Some(NodeKind::Paragraph),
                    Tag::Heading { level, .. } => Some(NodeKind::Heading(*level as u8)),
                    Tag::BlockQuote(kind) => Some(match kind {
                        Some(
                            k @ (BlockQuoteKind::Note
                            | BlockQuoteKind::Tip
                            | BlockQuoteKind::Important
                            | BlockQuoteKind::Warning
                            | BlockQuoteKind::Caution),
                        ) => NodeKind::Alert(Alert::from(*k)),
                        None => NodeKind::BlockQuote,
                    }),
                    Tag::CodeBlock(k) => Some(NodeKind::CodeBlock {
                        language: match k {
                            CodeBlockKind::Fenced(info) => info
                                .split_whitespace()
                                .next()
                                .filter(|w| !w.is_empty())
                                .map(str::to_owned),
                            CodeBlockKind::Indented => None,
                        },
                    }),
                    Tag::HtmlBlock => Some(NodeKind::Html),
                    Tag::List(start) => Some(NodeKind::List {
                        ordered: start.is_some(),
                    }),
                    Tag::Item => Some(NodeKind::ListItem { checked: None }),
                    Tag::FootnoteDefinition(_) => Some(NodeKind::Footnote),
                    Tag::Image { .. } => Some(NodeKind::Image),
                    Tag::Table(aligns) => Some(NodeKind::Table {
                        rows: 0,
                        cols: aligns.len(),
                    }),
                    Tag::TableHead | Tag::TableRow => {
                        let row = table_of(&nodes, parent).map_or(0, |t| match &nodes[t].kind {
                            NodeKind::Table { rows, .. } => *rows,
                            _ => 0,
                        });
                        if let Some(NodeKind::Table { rows, .. }) =
                            table_of(&nodes, parent).map(|t| &mut nodes[t].kind)
                        {
                            *rows += 1;
                        }
                        cells_in_row = 0;
                        Some(NodeKind::TableRow { row })
                    }
                    Tag::TableCell => {
                        let row = match parent.map(|p| &nodes[p].kind) {
                            Some(NodeKind::TableRow { row }) => *row,
                            _ => 0,
                        };
                        cells_in_row += 1;
                        Some(NodeKind::TableCell {
                            row,
                            col: cells_in_row - 1,
                        })
                    }
                    _ => None,
                };
                let ix = kind.map(|kind| {
                    let label = labelled(&kind).then(String::new);
                    nodes.push(Node {
                        kind,
                        range,
                        parent,
                        label,
                    });
                    nodes.len() - 1
                });
                open.push(ix);
            }
            Event::End(_) => {
                open.pop();
            }
            Event::Rule => nodes.push(Node {
                kind: NodeKind::Rule,
                range,
                parent: parent_of(&open),
                label: None,
            }),
            Event::DisplayMath(_) if parent_of(&open).is_none() => nodes.push(Node {
                kind: NodeKind::MathBlock,
                range,
                parent: None,
                label: None,
            }),
            // A `$$` block on its own arrives wrapped in a paragraph.
            Event::DisplayMath(_)
                if parent_of(&open).is_some_and(|p| {
                    nodes[p].kind == NodeKind::Paragraph
                        && same_trimmed(text, base, &nodes[p].range, &range)
                }) =>
            {
                if let Some(p) = parent_of(&open) {
                    nodes[p].kind = NodeKind::MathBlock;
                }
            }
            Event::TaskListMarker(checked) => {
                if let Some(p) = parent_of(&open) {
                    // In a tight list the marker is in the item; in a loose
                    // one, in its first paragraph.
                    let item = std::iter::successors(Some(p), |&i| nodes[i].parent)
                        .find(|&i| matches!(nodes[i].kind, NodeKind::ListItem { .. }));
                    if let Some(i) = item {
                        nodes[i].kind = NodeKind::ListItem {
                            checked: Some(checked),
                        };
                    }
                }
            }
            Event::Text(t) | Event::Code(t) | Event::InlineMath(t) | Event::DisplayMath(t) => {
                push_label(&mut nodes, &open, &t);
            }
            Event::SoftBreak | Event::HardBreak => push_label(&mut nodes, &open, " "),
            // A `<br>` (how a table cell holds a line break) separates words.
            Event::InlineHtml(h) if is_br(&h) => push_label(&mut nodes, &open, " "),
            _ => {}
        }
    }
    normalize(&mut nodes, text, base);
    finish_labels(&mut nodes);
    nodes
}

/// The table a row opened under `parent` belongs to: the parent itself.
fn table_of(nodes: &[Node], parent: Option<usize>) -> Option<usize> {
    parent.filter(|&p| matches!(nodes[p].kind, NodeKind::Table { .. }))
}

fn same_trimmed(text: &str, base: usize, a: &Range<usize>, b: &Range<usize>) -> bool {
    let get = |r: &Range<usize>| text.get(r.start - base..r.end - base).map(str::trim_end);
    get(a).zip(get(b)).is_some_and(|(a, b)| a == b)
}

/// Make ranges nest: each block but a table cell or image takes the line break it
/// ends at (a cell is inside its line: its row takes the break), then lies
/// inside its parent and starts no earlier than its previous sibling ends.
fn normalize(nodes: &mut [Node], text: &str, base: usize) {
    let end = base + text.len();
    for n in nodes.iter_mut() {
        let rest = text.get(n.range.end - base..).unwrap_or_default();
        let ended = text
            .get(n.range.start - base..n.range.end - base)
            .is_some_and(|t| t.ends_with('\n') || t.ends_with('\r') && !rest.starts_with('\n'));
        let cell = matches!(n.kind, NodeKind::TableCell { .. } | NodeKind::Image);
        if cell {
            // A cell never holds a line break, even at the end of a row
            // without a closing pipe; nor does an image, which is inline.
            let t = text
                .get(n.range.start - base..n.range.end - base)
                .unwrap_or_default();
            n.range.end -= t.len() - t.trim_end_matches(['\r', '\n']).len();
            n.range.end = n.range.end.min(end);
            continue;
        }
        if !n.range.is_empty() && !ended {
            if rest.starts_with("\r\n") {
                n.range.end += 2;
            } else if rest.starts_with(['\n', '\r']) {
                n.range.end += 1;
            }
        }
        n.range.end = n.range.end.min(end);
    }
    // Preorder: parents are already final when their children are seen.
    let mut last_child_end: Vec<Option<usize>> = vec![None; nodes.len()];
    let mut last_top_end = base;
    for i in 0..nodes.len() {
        let (lo, hi) = match nodes[i].parent {
            Some(p) => (
                last_child_end[p].unwrap_or(nodes[p].range.start),
                nodes[p].range.end,
            ),
            None => (last_top_end, end),
        };
        let s = nodes[i].range.start.clamp(lo, hi);
        let e = nodes[i].range.end.clamp(s, hi);
        nodes[i].range = s..e;
        match nodes[i].parent {
            Some(p) => last_child_end[p] = Some(e),
            None => last_top_end = e,
        }
    }
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn kinds(text: &str) -> Vec<(NodeKind, Option<usize>)> {
        block_tree(text, 0)
            .into_iter()
            .map(|n| (n.kind, n.parent))
            .collect()
    }

    #[test]
    fn headings_have_their_level_and_plain_text() {
        let t = "# One\n\nSetext *two*\n---\n\n### `three` ###\n";
        let nodes = block_tree(t, 0);
        let heads: Vec<_> = nodes
            .iter()
            .map(|n| (n.kind.clone(), n.label.as_deref().unwrap_or("")))
            .collect();
        assert_eq!(
            heads,
            [
                (NodeKind::Heading(1), "One"),
                (NodeKind::Heading(2), "Setext two"),
                (NodeKind::Heading(3), "three"),
            ]
        );
        // A heading takes its line break; the blank line is outside.
        assert_eq!(&t[nodes[0].range.clone()], "# One\n");
    }

    #[test]
    fn nested_lists_and_task_items() {
        let t = "- a\n  1. b\n  2. [x] c\n- [ ] d\n";
        use NodeKind::*;
        assert_eq!(
            kinds(t),
            [
                (List { ordered: false }, None),
                (ListItem { checked: None }, Some(0)),
                (List { ordered: true }, Some(1)),
                (ListItem { checked: None }, Some(2)),
                (
                    ListItem {
                        checked: Some(true)
                    },
                    Some(2)
                ),
                (
                    ListItem {
                        checked: Some(false)
                    },
                    Some(0)
                ),
            ]
        );
        // A loose task item: the marker is in its paragraph.
        let loose = kinds("- [x] a\n\n- b\n");
        assert_eq!(
            loose[1].0,
            ListItem {
                checked: Some(true)
            }
        );
        assert_eq!(loose[2], (Paragraph, Some(1)));
    }

    #[test]
    fn quotes_alerts_code_rules_and_math() {
        use NodeKind::*;
        let t = "> q\n\n> [!WARNING]\n> careful\n\n```rust x\nfn\n```\n\n    indented\n\n***\n\n$$\nx\n$$\n";
        let k: Vec<_> = kinds(t).into_iter().map(|(k, _)| k).collect();
        assert_eq!(
            k,
            [
                BlockQuote,
                Paragraph,
                Alert(crate::decorate::Alert::Warning),
                Paragraph,
                CodeBlock {
                    language: Some("rust".into())
                },
                CodeBlock { language: None },
                Rule,
                MathBlock,
            ]
        );
    }

    #[test]
    fn tables_number_rows_and_cells_from_the_header() {
        let t = "| a | b |\n|---|:-:|\n| 1 | **2** |\n| 3 |\n";
        let nodes = block_tree(t, 10);
        use NodeKind::*;
        assert_eq!(nodes[0].kind, Table { rows: 3, cols: 2 });
        let cells: Vec<_> = nodes
            .iter()
            .filter_map(|n| match n.kind {
                TableCell { row, col } => Some((row, col, n.label.clone().unwrap_or_default())),
                _ => None,
            })
            .collect();
        assert_eq!(
            cells,
            [
                (0, 0, "a".into()),
                (0, 1, "b".into()),
                (1, 0, "1".into()),
                (1, 1, "2".into()),
                (2, 0, "3".into()),
                (2, 1, String::new()),
            ]
        );
        let rows: Vec<_> = nodes
            .iter()
            .filter_map(|n| match n.kind {
                TableRow { row } => Some((row, n.range.start - 10)),
                _ => None,
            })
            .collect();
        assert_eq!(rows, [(0, 0), (1, 20), (2, 34)]);
        // A cell's range is within its row and its line.
        for n in &nodes {
            if let (TableCell { .. }, Some(p)) = (&n.kind, n.parent) {
                assert!(nodes[p].range.start <= n.range.start && n.range.end <= nodes[p].range.end);
            }
        }
    }

    #[test]
    fn crlf_line_breaks_go_with_their_block() {
        let t = "# H\r\n\r\npara\r\nmore\r\n";
        let nodes = block_tree(t, 0);
        assert_eq!(&t[nodes[0].range.clone()], "# H\r\n");
        assert_eq!(&t[nodes[1].range.clone()], "para\r\nmore\r\n");
    }

    #[test]
    fn cells_of_ragged_crlf_rows_stay_on_their_line() {
        // Found by the Neon review: a row without a closing pipe gave its
        // last cell the line break, so the cell reached the next line.
        let t = "| a | b |\r\n|---|---|\r\n| 1 | 2\r\n| 3\r\n\r\nafter\r\n";
        let nodes = block_tree(t, 0);
        for n in &nodes {
            if let NodeKind::TableCell { .. } = n.kind {
                let text = &t[n.range.clone()];
                assert!(!text.contains(['\r', '\n']), "{:?} {text:?}", n.kind);
                let p = n.parent.unwrap();
                assert!(n.range.end <= nodes[p].range.end);
            }
        }
        // Rows still take their line break.
        let rows: Vec<_> = nodes
            .iter()
            .filter(|n| matches!(n.kind, NodeKind::TableRow { .. }))
            .map(|n| &t[n.range.clone()])
            .collect();
        assert!(rows.iter().all(|r| r.ends_with("\r\n")), "{rows:?}");
        assert!(t[nodes[0].range.clone()].ends_with("| 3\r\n"));
    }

    #[test]
    fn a_br_in_a_cell_separates_words() {
        let t = "| a<br>b | c<BR/>d<br />e |\n|---|---|\n";
        let labels: Vec<_> = block_tree(t, 0)
            .into_iter()
            .filter_map(|n| n.label)
            .collect();
        assert_eq!(labels, ["a b", "c d e"]);
        assert_eq!(cell_text("x<br>**y**"), "x y");
        assert_eq!(cell_text("`a \\| b`"), "a | b");
    }

    #[test]
    fn paragraphs_and_items_are_named_by_their_own_text() {
        let t = "- one *a*\n  - two\n- [x] three\n\nSome\ntext\n";
        let labels: Vec<_> = block_tree(t, 0)
            .into_iter()
            .map(|n| (n.kind, n.label))
            .collect();
        use NodeKind::*;
        assert_eq!(
            labels,
            [
                (List { ordered: false }, None),
                (ListItem { checked: None }, Some("one a".into())),
                (List { ordered: false }, None),
                (ListItem { checked: None }, Some("two".into())),
                (
                    ListItem {
                        checked: Some(true)
                    },
                    Some("three".into())
                ),
                (Paragraph, Some("Some text".into())),
            ]
        );
        // A long paragraph is named by its start.
        let long = "word ".repeat(100);
        let l = block_tree(&long, 0)[0].label.clone().unwrap();
        assert_eq!(l.chars().count(), LABEL_MAX + 1);
        assert!(l.ends_with('…'));
    }

    #[test]
    fn images_are_named_by_their_alt_text() {
        let t = "see ![a **cat**](c.png)\n\n![](e.png)\n";
        let n = block_tree(t, 0);
        let k: Vec<_> = n
            .iter()
            .map(|n| (n.kind.clone(), n.label.as_deref(), n.parent))
            .collect();
        assert_eq!(
            k,
            [
                (NodeKind::Paragraph, Some("see"), None),
                (NodeKind::Image, Some("a cat"), Some(0)),
                (NodeKind::Paragraph, None, None),
                (NodeKind::Image, Some(""), Some(2)),
            ]
        );
        assert_eq!(&t[n[1].range.clone()], "![a **cat**](c.png)");
    }

    #[test]
    fn front_matter_is_one_node() {
        let t = "---\na: 1\n---\n- x\n";
        let n = block_tree(t, 0);
        assert_eq!(n[0].kind, NodeKind::FrontMatter(FrontMatterKind::Yaml));
        assert_eq!(&t[n[0].range.clone()], "---\na: 1\n---\n");
        assert_eq!(n[0].label, None);
        assert_eq!(n[1].kind, NodeKind::List { ordered: false });
        assert_eq!(n[2].parent, Some(1));
        // Elsewhere, it is what it always was.
        assert_eq!(block_tree(t, 3)[0].kind, NodeKind::Rule);
    }

    proptest! {
        #[test]
        fn blocks_nest_in_order(s in "([-*>#|` x\\[\\]1.!:$a]|\r\n|\n){0,200}") {
            let nodes = block_tree(&s, 5);
            let mut last_end: Vec<usize> = vec![5; nodes.len() + 1];
            for (i, n) in nodes.iter().enumerate() {
                prop_assert!(n.range.start <= n.range.end && n.range.end <= s.len() + 5);
                prop_assert!(s.is_char_boundary(n.range.start - 5));
                prop_assert!(s.is_char_boundary(n.range.end - 5));
                let slot = n.parent.unwrap_or(nodes.len());
                if let Some(p) = n.parent {
                    prop_assert!(p < i);
                    prop_assert!(nodes[p].range.start <= n.range.start);
                    prop_assert!(n.range.end <= nodes[p].range.end);
                }
                prop_assert!(last_end[slot] <= n.range.start);
                last_end[slot] = n.range.end;
            }
        }
    }
}
