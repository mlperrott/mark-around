//! Dialect parser wrapper and top-level block index (ADR-0003).
//! Ranges are byte offsets into the text; the text is never re-serialized.

pub mod decorate;

use pulldown_cmark::{BlockQuoteKind, Event, Options, Parser, Tag};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Paragraph,
    Heading(u8),
    CodeBlock,
    BlockQuote,
    /// GitHub alert, e.g. `> [!NOTE]`.
    Alert,
    List,
    Table,
    Rule,
    Html,
    Footnote,
    MathBlock,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    pub range: Range<usize>,
}

pub fn dialect_options() -> Options {
    Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM
        | Options::ENABLE_MATH
}

#[derive(Debug, Default, Clone)]
pub struct BlockIndex {
    blocks: Vec<Block>,
}

impl BlockIndex {
    pub fn parse(text: &str) -> Self {
        let mut blocks = Vec::new();
        let mut depth = 0usize;
        for (ev, range) in Parser::new_ext(text, dialect_options()).into_offset_iter() {
            match ev {
                Event::Start(tag) => {
                    if depth == 0 {
                        blocks.push(Block {
                            kind: kind_of(&tag),
                            range,
                        });
                    }
                    depth += 1;
                }
                Event::End(_) => depth -= 1,
                Event::Rule if depth == 0 => blocks.push(Block {
                    kind: BlockKind::Rule,
                    range,
                }),
                Event::Html(_) if depth == 0 => blocks.push(Block {
                    kind: BlockKind::Html,
                    range,
                }),
                Event::DisplayMath(_) if depth == 0 => blocks.push(Block {
                    kind: BlockKind::MathBlock,
                    range,
                }),
                // A `$$` block on its own arrives wrapped in a paragraph.
                Event::DisplayMath(_) if depth == 1 => {
                    if let Some(last) = blocks.last_mut() {
                        let same = text
                            .get(last.range.clone())
                            .zip(text.get(range))
                            .is_some_and(|(para, math)| para.trim_end() == math.trim_end());
                        if last.kind == BlockKind::Paragraph && same {
                            last.kind = BlockKind::MathBlock;
                        }
                    }
                }
                _ => {}
            }
        }
        Self { blocks }
    }

    /// Update the index after `removed` at `start` was replaced by `new_len`
    /// bytes; `text` is the *new* full text. Single-line edits inside one
    /// paragraph or heading re-parse only that block. Anything else falls
    /// back to a full parse (the ADR-0003 safety net).
    pub fn reparse(&mut self, text: &str, start: usize, removed: &str, new_len: usize) {
        self.reparse_with(
            |r| text.get(r).map(str::to_owned),
            || text.to_owned(),
            start,
            removed,
            new_len,
        );
    }

    /// Like [`reparse`](Self::reparse), but reads the new text through
    /// `slice` (a byte range, `None` if invalid) and only builds the `full`
    /// text when it must parse everything. Returns true when the fast path
    /// was taken: block kinds and line structure are then unchanged.
    pub fn reparse_with(
        &mut self,
        slice: impl Fn(Range<usize>) -> Option<String>,
        full: impl FnOnce() -> String,
        start: usize,
        removed: &str,
        new_len: usize,
    ) -> bool {
        if self.try_fast_reparse(&slice, start, removed, new_len) {
            return true;
        }
        *self = Self::parse(&full());
        false
    }

    fn try_fast_reparse(
        &mut self,
        slice: &impl Fn(Range<usize>) -> Option<String>,
        start: usize,
        removed: &str,
        new_len: usize,
    ) -> bool {
        let old_len = removed.len();
        let global = |t: &str| t.contains(['`', '~', '$', '<']);
        let Some(inserted) = start.checked_add(new_len).and_then(|e| slice(start..e)) else {
            return false;
        };
        if removed.contains(['\n', '\r'])
            || inserted.contains(['\n', '\r'])
            || global(removed)
            || global(&inserted)
        {
            return false;
        }
        let delta = new_len as isize - old_len as isize;
        let shift = |o: usize| (o as isize + delta) as usize;
        // Re-parse just the containing leaf block and splice it back; the
        // result must still be exactly one block of the same kind.
        let Some(i) = self
            .blocks
            .iter()
            .position(|b| b.range.start < start && start + old_len < b.range.end)
        else {
            return false;
        };
        let b = &self.blocks[i];
        // A paragraph directly followed by another block can change what
        // that block is (e.g. it becomes a table header), so only take the
        // fast path when something separates them.
        let adjacent = self
            .blocks
            .get(i + 1)
            .is_some_and(|n| n.range.start <= b.range.end);
        // Likewise a preceding block can absorb this one (list continuation).
        let prev_adjacent = i > 0 && self.blocks[i - 1].range.end >= b.range.start;
        let leaf = !prev_adjacent
            && match b.kind {
                BlockKind::Paragraph => !adjacent,
                BlockKind::Heading(_) => true,
                _ => false,
            };
        if !leaf {
            return false;
        }
        let (s0, e0) = (b.range.start, shift(b.range.end));
        let fresh = slice(s0..e0)
            .map(|t| Self::parse(&t).blocks)
            .unwrap_or_default();
        if fresh.len() == 1 && fresh[0].kind == b.kind && fresh[0].range == (0..e0 - s0) {
            self.blocks[i].range = s0..e0;
            for b in &mut self.blocks[i + 1..] {
                b.range = shift(b.range.start)..shift(b.range.end);
            }
            return true;
        }
        false
    }

    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    /// The top-level block containing byte `offset`, if any.
    pub fn block_at(&self, offset: usize) -> Option<&Block> {
        let i = self.blocks.partition_point(|b| b.range.end <= offset);
        self.blocks.get(i).filter(|b| b.range.start <= offset)
    }
}

fn kind_of(tag: &Tag) -> BlockKind {
    match tag {
        Tag::Paragraph => BlockKind::Paragraph,
        Tag::Heading { level, .. } => BlockKind::Heading(*level as u8),
        Tag::CodeBlock(_) => BlockKind::CodeBlock,
        Tag::BlockQuote(Some(
            _k @ (BlockQuoteKind::Note
            | BlockQuoteKind::Tip
            | BlockQuoteKind::Important
            | BlockQuoteKind::Warning
            | BlockQuoteKind::Caution),
        )) => BlockKind::Alert,
        Tag::BlockQuote(None) => BlockKind::BlockQuote,
        Tag::List(_) => BlockKind::List,
        Tag::Table(_) => BlockKind::Table,
        Tag::FootnoteDefinition(_) => BlockKind::Footnote,
        Tag::HtmlBlock => BlockKind::Html,
        _ => BlockKind::Other,
    }
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn piece() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![
            "# ",
            "## ",
            "text",
            " word",
            "\n",
            "\n\n",
            "- ",
            "> ",
            "1. ",
            "```\n",
            "| a | b |\n",
            "|---|---|\n",
            "---\n",
            "$$\n",
            "[x]: u\n",
            "    ",
            "*",
            "_",
            "<div>\n",
        ])
    }

    #[test]
    fn paragraph_edit_can_turn_into_table_header() {
        // Found by CI: removing "text" makes the paragraph the table header.
        let old = "| a | b |\n| a | b |\n# | a | b |\ntext| a | b |\n|---|---|\n|---|---|\n";
        let mut idx = BlockIndex::parse(old);
        let start = old.find("text").unwrap();
        let new = old.replacen("text", "", 1);
        idx.reparse(&new, start, "text", 0);
        assert_eq!(idx.blocks(), BlockIndex::parse(&new).blocks());
    }

    #[test]
    fn heading_after_list_is_not_fast_pathed() {
        // Found by a 3M-case run: a list can absorb the following lines.
        let old = "- | a | b |\n| a | b |\n    |---|---|\n---\n## ## x\n";
        let mut idx = BlockIndex::parse(old);
        let start = old.find("    |").unwrap() + 1;
        let new = format!("{}{}", &old[..start], &old[start + 4..]);
        idx.reparse(&new, start, &old[start..start + 4], 0);
        assert_eq!(idx.blocks(), BlockIndex::parse(&new).blocks());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(5000)
        ))]
        #[test]
        fn incremental_matches_full(
            parts in prop::collection::vec(piece(), 1..30),
            a in 0usize..200, b in 0usize..8, ins in prop::collection::vec(piece(), 0..3),
        ) {
            let old: String = parts.concat();
            let mut idx = BlockIndex::parse(&old);
            let start = a % (old.len() + 1);
            let end = (start + b).min(old.len());
            prop_assume!(old.is_char_boundary(start) && old.is_char_boundary(end));
            let ins: String = ins.concat();
            let mut new = old.clone();
            new.replace_range(start..end, &ins);
            idx.reparse(&new, start, &old[start..end], ins.len());
            let full = BlockIndex::parse(&new);
            prop_assert_eq!(idx.blocks(), full.blocks());
        }
    }

    #[test]
    fn indexes_blocks_with_byte_ranges() {
        let t = "# Title\n\npara\n\n> [!NOTE]\n> hi\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n---\n\n$$\nx\n$$\n";
        let idx = BlockIndex::parse(t);
        let kinds: Vec<_> = idx.blocks().iter().map(|b| b.kind).collect();
        assert_eq!(
            kinds,
            [
                BlockKind::Heading(1),
                BlockKind::Paragraph,
                BlockKind::Alert,
                BlockKind::Table,
                BlockKind::Rule,
                BlockKind::MathBlock
            ]
        );
        let tb = idx.block_at(t.find("| 1").unwrap()).unwrap();
        assert_eq!(tb.kind, BlockKind::Table);
        assert!(t[tb.range.clone()].starts_with("| a"));
        assert!(idx.block_at(t.find("\n\npara").unwrap() + 1).is_none());
    }
}
