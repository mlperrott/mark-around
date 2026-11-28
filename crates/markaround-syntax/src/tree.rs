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
use crate::dialect_options;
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
}

/// One block, in preorder: a parent comes before its children, and
/// siblings come in Document order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub kind: NodeKind,
    pub range: Range<usize>,
    /// Index of the enclosing block in the same list.
    pub parent: Option<usize>,
    /// The plain text of a heading or table cell (no markers, no inline
    /// syntax), which is what it is called.
    pub label: Option<String>,
}

/// The blocks of `text`, which must start at a top-level block boundary
/// (the start of a line where a top-level block starts, or the start of
/// the Document) and lies at Document offset `base`.
pub fn block_tree(text: &str, base: usize) -> Vec<Node> {
    let mut nodes: Vec<Node> = vec![];
    // The open tags: the block node they opened, if any (inline tags
    // open none).
    let mut open: Vec<Option<usize>> = vec![];
    // The innermost open block that collects a label.
    let mut labelling: Option<usize> = None;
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
                    let labelled =
                        matches!(kind, NodeKind::Heading(_) | NodeKind::TableCell { .. });
                    nodes.push(Node {
                        kind,
                        range,
                        parent,
                        label: labelled.then(String::new),
                    });
                    if labelled {
                        labelling = Some(nodes.len() - 1);
                    }
                    nodes.len() - 1
                });
                open.push(ix);
            }
            Event::End(_) => {
                if let Some(Some(ix)) = open.pop() {
                    if labelling == Some(ix) {
                        labelling = None;
                    }
                }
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
                if let Some(l) = labelling.and_then(|i| nodes[i].label.as_mut()) {
                    l.push_str(&t);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some(l) = labelling.and_then(|i| nodes[i].label.as_mut()) {
                    l.push(' ');
                }
            }
            _ => {}
        }
    }
    normalize(&mut nodes, text, base);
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

/// Make ranges nest: each block takes the line break it ends at, then lies
/// inside its parent and starts no earlier than its previous sibling ends.
fn normalize(nodes: &mut [Node], text: &str, base: usize) {
    let end = base + text.len();
    for n in nodes.iter_mut() {
        let rest = text.get(n.range.end - base..).unwrap_or_default();
        let ended = text
            .get(n.range.start - base..n.range.end - base)
            .is_some_and(|t| t.ends_with('\n') || t.ends_with('\r') && !rest.starts_with('\n'));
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

    proptest! {
        #[test]
        fn blocks_nest_in_order(s in "([-*>#|` x\\[\\]1.!:$a]|\r\n|\n){0,200}") {
            let nodes = block_tree(&s, 5);
            let mut last_end: Vec<usize> = vec![5; nodes.len() + 1];
            for (i, n) in nodes.iter().enumerate() {
                prop_assert!(n.range.start <= n.range.end && n.range.end <= s.len() + 5);
                prop_assert!(s.is_char_boundary(n.range.start - 5));
                prop_assert!(s.is_char_boundary(n.range.end - 5));
                let slot = n.parent.map_or(nodes.len(), |p| p);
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
