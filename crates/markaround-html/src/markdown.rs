//! Markdown blocks, and their lines.

use crate::inline::{self, Context, Inline};
use markaround_table::{Align, Table};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Block {
    Para(Vec<Inline>),
    Heading(u8, Vec<Inline>),
    Code {
        lang: String,
        text: String,
    },
    Quote(Vec<Block>),
    List(List),
    /// Cells already written as Markdown, the first row the header.
    Table {
        rows: Vec<Vec<String>>,
        aligns: Vec<Align>,
    },
    Rule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct List {
    pub ordered: bool,
    pub start: u64,
    pub items: Vec<Item>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Item {
    /// A task list item, checked or not.
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

/// The largest number an ordered list marker holds (nine digits).
const MAX_NUMBER: u64 = 999_999_999;

/// `blocks` as lines, a blank line between blocks.
pub(crate) fn lines(blocks: &[Block]) -> Vec<String> {
    let mut out = vec![];
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            out.push(String::new());
        }
        out.extend(block_lines(b));
    }
    out
}

fn block_lines(b: &Block) -> Vec<String> {
    match b {
        Block::Para(items) => split(&inline::write(items, Context::Paragraph)),
        Block::Heading(level, items) => {
            let hashes = "#".repeat(usize::from((*level).clamp(1, 6)));
            vec![format!(
                "{hashes} {}",
                inline::write(items, Context::Heading)
            )]
        }
        Block::Code { lang, text } => {
            let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
            let fence = "`".repeat((longest + 1).max(3));
            let mut v = vec![format!("{fence}{lang}")];
            v.extend(split(text));
            v.push(fence);
            v
        }
        Block::Quote(blocks) => lines(blocks)
            .into_iter()
            .map(|l| {
                if l.is_empty() {
                    ">".into()
                } else {
                    format!("> {l}")
                }
            })
            .collect(),
        Block::List(list) => list_lines(list),
        Block::Table { rows, aligns } => {
            Table::from_cells_aligned(rows, aligns, "\n").map_or_else(Vec::new, |t| split(&t))
        }
        Block::Rule => vec!["---".into()],
    }
}

/// Lines, whichever line break ends them: the Markdown's line endings are
/// the Document's alone.
fn split(s: &str) -> Vec<String> {
    s.replace("\r\n", "\n")
        .split(['\n', '\r'])
        .map(str::to_string)
        .collect()
}

/// A tight list holds items of one paragraph each (a nested list may
/// follow it); any other item makes the list loose, its items and their
/// blocks apart by blank lines. So does a task item starting with another
/// block, whose marker is apart from it.
fn list_lines(list: &List) -> Vec<String> {
    let tight = list.items.iter().all(|it| match it.blocks.as_slice() {
        [] => true,
        [first, rest @ ..] => {
            (rest.is_empty() || matches!(first, Block::Para(_) | Block::List(_)))
                && rest.iter().all(|b| matches!(b, Block::List(_)))
                && !marker_apart(it)
        }
    });
    // An ordered list marker has at most nine digits: the last item's too.
    let last = (list.items.len() as u64).saturating_sub(1);
    let start = list.start.min(MAX_NUMBER.saturating_sub(last));
    let mut out = vec![];
    for (n, it) in list.items.iter().enumerate() {
        if n > 0 && !tight {
            out.push(String::new());
        }
        let marker = if list.ordered {
            format!("{}.", start.saturating_add(n as u64))
        } else {
            "-".to_string()
        };
        let task = match it.task {
            Some(true) => " [x]",
            Some(false) => " [ ]",
            None => "",
        };
        let inner = if tight {
            it.blocks.iter().flat_map(block_lines).collect()
        } else {
            lines(&it.blocks)
        };
        let indent = " ".repeat(marker.len() + 1);
        let mut rest = inner.into_iter();
        let apart = marker_apart(it);
        let first = if apart { None } else { rest.next() };
        match first {
            Some(first) => out.push(format!("{marker}{task} {first}")),
            None => out.push(format!("{marker}{task}")),
        }
        if apart {
            out.push(String::new());
        }
        out.extend(rest.map(|l| {
            if l.is_empty() {
                l
            } else {
                format!("{indent}{l}")
            }
        }));
    }
    out
}

/// A task item whose first block is not a paragraph: its marker, read
/// only before a paragraph's text, goes on a line of its own and a blank
/// line after it (a rule or table under it would read it as their text).
fn marker_apart(it: &Item) -> bool {
    it.task.is_some() && !matches!(it.blocks.first(), None | Some(Block::Para(_)))
}
