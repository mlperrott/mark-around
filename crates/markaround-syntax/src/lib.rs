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
