//! Dialect parser wrapper and top-level block index (ADR-0003).
//! Ranges are byte offsets into the text; the text is never re-serialized.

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
                        let para = &text[last.range.clone()];
                        if last.kind == BlockKind::Paragraph
                            && para.trim_end() == text[range].trim_end()
                        {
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
        let old_len = removed.len();
        let global = |t: &str| t.contains(['`', '~', '$', '<']);
        let Some(inserted) = start.checked_add(new_len).and_then(|e| text.get(start..e)) else {
            *self = Self::parse(text);
            return;
        };
        if removed.contains(['\n', '\r'])
            || inserted.contains(['\n', '\r'])
            || global(removed)
            || global(inserted)
        {
            *self = Self::parse(text);
            return;
        }
        let delta = new_len as isize - old_len as isize;
        let shift = |o: usize| (o as isize + delta) as usize;
        // Re-parse just the containing leaf block and splice it back; the
        // result must still be exactly one block of the same kind.
        let i = self
            .blocks
            .iter()
            .position(|b| b.range.start < start && start + old_len < b.range.end);
        if let Some(i) = i {
            let b = &self.blocks[i];
            if matches!(b.kind, BlockKind::Paragraph | BlockKind::Heading(_)) {
                let (s0, e0) = (b.range.start, shift(b.range.end));
                let fresh = text
                    .get(s0..e0)
                    .map(|t| Self::parse(t).blocks)
                    .unwrap_or_default();
                if fresh.len() == 1 && fresh[0].kind == b.kind && fresh[0].range == (0..e0 - s0) {
                    self.blocks[i].range = s0..e0;
                    for b in &mut self.blocks[i + 1..] {
                        b.range = shift(b.range.start)..shift(b.range.end);
                    }
                    return;
                }
            }
        }
        *self = Self::parse(text);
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

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(5000))]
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
