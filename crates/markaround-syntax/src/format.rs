//! The formatting at the cursor, for the Ribbon's live state (PRD 4.5, 5).
//! Built from one top-level block of the block index, parsed alone with
//! pulldown-cmark (ADR-0003). Nothing here changes the text.

use crate::dialect_options;
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::ops::Range;

/// What formatting applies at the cursor or across the selection, packed
/// so the Ribbon can compare it in one step and re-render only on change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ActiveFormatFlags(u16);

impl ActiveFormatFlags {
    pub const NONE: Self = Self(0);
    pub const BOLD: Self = Self(1 << 0);
    pub const ITALIC: Self = Self(1 << 1);
    pub const STRIKETHROUGH: Self = Self(1 << 2);
    /// Inline code.
    pub const CODE: Self = Self(1 << 3);
    /// A block quote or alert.
    pub const BLOCKQUOTE: Self = Self(1 << 4);
    pub const BULLETED_LIST: Self = Self(1 << 5);
    pub const NUMBERED_LIST: Self = Self(1 << 6);
    pub const TASK_LIST: Self = Self(1 << 7);
    /// Inside a fenced or indented code block, where inline commands do
    /// not apply.
    pub const CODE_BLOCK: Self = Self(1 << 8);
    const HEADING_SHIFT: u16 = 12;
    const HEADING_MASK: u16 = 0b111 << Self::HEADING_SHIFT;

    pub fn bits(self) -> u16 {
        self.0
    }

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    /// The heading level, 1 to 6, or 0 for none.
    pub fn heading(self) -> u8 {
        ((self.0 & Self::HEADING_MASK) >> Self::HEADING_SHIFT) as u8
    }

    /// Set the heading level; anything above 6 is treated as 0.
    pub fn set_heading(&mut self, level: u8) {
        let level = if level <= 6 { level as u16 } else { 0 };
        self.0 = (self.0 & !Self::HEADING_MASK) | (level << Self::HEADING_SHIFT);
    }
}

impl std::ops::BitOr for ActiveFormatFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

/// One top-level block's formatting structure, parsed once so the flags
/// at any selection inside it can be read without parsing again (the
/// caller caches it per block and drops it on every edit).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockFormat {
    /// The block's Document range.
    range: Range<usize>,
    /// Bold, italic, strikethrough and inline code spans, each sorted.
    inline: [Vec<Range<usize>>; 4],
    headings: Vec<(Range<usize>, u8)>,
    quotes: Vec<Range<usize>>,
    code_blocks: Vec<Range<usize>>,
    /// List items: range, nesting depth, flags (list kind and task).
    items: Vec<(Range<usize>, usize, ActiveFormatFlags)>,
    text_ends_with_newline: bool,
    /// Each line's start and the end of its leading spaces and tabs
    /// (Document offsets), to tell a caret in a line's indentation.
    indents: Vec<(usize, usize)>,
}

impl BlockFormat {
    /// Parse `block`, one top-level block whose first byte is at `base` in
    /// the Document. `None` if `base + block.len()` overflows.
    pub fn parse(block: &str, base: usize) -> Option<Self> {
        let end = base.checked_add(block.len())?;
        let mut f = BlockFormat {
            range: base..end,
            text_ends_with_newline: block.ends_with('\n'),
            ..Default::default()
        };
        // Each line's leading spaces and tabs: (start, end) in Document
        // offsets.
        let mut at = base;
        for line in block.split_inclusive('\n') {
            let lead = line
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            f.indents.push((at, at + lead));
            at += line.len();
        }
        // At the Document's start, Front Matter is raw text, like code; the
        // rest is parsed after it, as the block index does.
        let (block, base) = match (base == 0).then(|| crate::front_matter(block)).flatten() {
            Some(fm) => {
                f.code_blocks.push(fm.range.clone());
                (block.get(fm.range.end..).unwrap_or_default(), fm.range.end)
            }
            None => (block, base),
        };
        let mut lists: Vec<bool> = vec![];
        // Open items: (ordered, range, task).
        let mut open: Vec<(bool, Range<usize>, bool)> = vec![];
        for (ev, r) in Parser::new_ext(block, dialect_options()).into_offset_iter() {
            let r = r.start + base..r.end + base;
            match ev {
                Event::Start(tag) => match tag {
                    Tag::Strong => f.inline[0].push(r),
                    Tag::Emphasis => f.inline[1].push(r),
                    Tag::Strikethrough => f.inline[2].push(r),
                    Tag::Heading { level, .. } => f.headings.push((r, level as u8)),
                    Tag::BlockQuote(_) => f.quotes.push(r),
                    Tag::CodeBlock(_) => f.code_blocks.push(r),
                    Tag::List(start) => lists.push(start.is_some()),
                    Tag::Item => open.push((lists.last().copied().unwrap_or(false), r, false)),
                    _ => {}
                },
                Event::End(TagEnd::List(_)) => {
                    lists.pop();
                }
                Event::End(TagEnd::Item) => {
                    if let Some((ordered, r, task)) = open.pop() {
                        let mut k = if ordered {
                            ActiveFormatFlags::NUMBERED_LIST
                        } else {
                            ActiveFormatFlags::BULLETED_LIST
                        };
                        if task {
                            k.insert(ActiveFormatFlags::TASK_LIST);
                        }
                        f.items.push((r, open.len(), k));
                    }
                }
                Event::Code(_) => f.inline[3].push(r),
                Event::TaskListMarker(_) => {
                    if let Some(item) = open.last_mut() {
                        item.2 = true;
                    }
                }
                _ => {}
            }
        }
        for v in &mut f.inline {
            v.sort_by_key(|r| (r.start, r.end));
        }
        Some(f)
    }

    /// The block's Document range.
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    /// True if a block-level element spanning `r` holds position `p`: from
    /// its start (or the indentation before it on its first line) to its
    /// end. A range that ends the block without a line break also holds
    /// its end (the caret after the last character of the Document).
    fn holds(&self, r: &Range<usize>, p: usize) -> bool {
        let starts = r.start <= p || {
            // `p` in the leading indentation of the line `r` starts on.
            let i = self.indents.partition_point(|&(s, _)| s <= r.start);
            i > 0 && {
                let (s, e) = self.indents[i - 1];
                s <= p && r.start <= e
            }
        };
        starts
            && (p < r.end
                || (p == r.end && r.end == self.range.end && !self.text_ends_with_newline))
    }

    /// The flags at selection `sel` (Document offsets).
    ///
    /// Inline styles (bold, italic, strikethrough, inline code) are active
    /// when the caret is strictly inside a styled span, delimiters included,
    /// or when one span covers the whole selection; a selection running
    /// past the block has none. Block styles (heading, quote, lists, code
    /// block) are read at the selection's start; the list kind is that of
    /// the innermost item. A selection starting outside the block, or an
    /// inverted one, gives no flags.
    pub fn at(&self, sel: Range<usize>) -> ActiveFormatFlags {
        let mut flags = ActiveFormatFlags::NONE;
        if sel.start > sel.end || sel.start < self.range.start || sel.start > self.range.end {
            return flags;
        }
        let p = sel.start;
        if let Some((_, level)) = self.headings.iter().find(|(r, _)| self.holds(r, p)) {
            flags.set_heading(*level);
        }
        if self.quotes.iter().any(|r| self.holds(r, p)) {
            flags.insert(ActiveFormatFlags::BLOCKQUOTE);
        }
        if self.code_blocks.iter().any(|r| self.holds(r, p)) {
            flags.insert(ActiveFormatFlags::CODE_BLOCK);
        }
        if let Some((_, _, k)) = self
            .items
            .iter()
            .filter(|(r, _, _)| self.holds(r, p))
            .max_by_key(|(_, d, _)| *d)
        {
            flags.insert(*k);
        }
        let styles = [
            ActiveFormatFlags::BOLD,
            ActiveFormatFlags::ITALIC,
            ActiveFormatFlags::STRIKETHROUGH,
            ActiveFormatFlags::CODE,
        ];
        for (ranges, style) in self.inline.iter().zip(styles) {
            if sel.end <= self.range.end && covers(ranges, &sel) {
                flags.insert(style);
            }
        }
        flags
    }
}

/// The formatting of `block`, one top-level block whose first byte is at
/// `base` in the Document, at selection `sel` (Document offsets); see
/// [`BlockFormat::at`]. Offsets that overflow give no flags.
pub fn active_format(block: &str, base: usize, sel: Range<usize>) -> ActiveFormatFlags {
    BlockFormat::parse(block, base).map_or(ActiveFormatFlags::NONE, |f| f.at(sel))
}

/// True if the caret `sel` (empty) is strictly inside one of `ranges`, or
/// one of them covers the whole selection. Touching spans are not merged:
/// a command toggles one span, so the flag must mean the same.
fn covers(ranges: &[Range<usize>], sel: &Range<usize>) -> bool {
    // Sorted by start: only ranges starting at or before the selection.
    let n = ranges.partition_point(|r| r.start <= sel.start);
    ranges[..n].iter().any(|r| {
        if sel.is_empty() {
            r.start < sel.start && sel.start < r.end
        } else {
            sel.end <= r.end
        }
    })
}

#[cfg(test)]
mod tests {
    use super::ActiveFormatFlags as F;
    use super::*;

    fn at(text: &str, needle: &str) -> F {
        let p = text.find(needle).expect("needle");
        active_format(text, 0, p..p)
    }

    #[test]
    fn front_matter_is_raw_text_like_code() {
        // Found by the Neon review: Source Mode parses the lines around
        // the caret, and read the closing fence as a Heading 2 underline.
        let t = "---\ntitle: x\n---\n";
        for p in [0, 5, t.len() - 2] {
            assert_eq!(active_format(t, 0, p..p), F::CODE_BLOCK, "{p}");
        }
        // What follows is parsed after it.
        let t = "+++\na = 1\n+++\n# **Title**\n";
        assert_eq!(at(t, "a = 1"), F::CODE_BLOCK);
        let mut h1 = F::BOLD;
        h1.set_heading(1);
        assert_eq!(at(t, "itle"), h1);
        // Only at the Document's start.
        assert!(!active_format(t, 10, 15..15).contains(F::CODE_BLOCK));
    }

    #[test]
    fn heading_bits_round_trip() {
        let mut f = F::BOLD | F::TASK_LIST;
        for l in 0..=6 {
            f.set_heading(l);
            assert_eq!(f.heading(), l);
            assert!(f.contains(F::BOLD | F::TASK_LIST));
        }
        f.set_heading(9);
        assert_eq!(f.heading(), 0);
    }

    #[test]
    fn inline_styles_at_the_caret() {
        let t = "a **bold *both*** and ~~gone~~ `code` _it_\n";
        assert_eq!(at(t, "old"), F::BOLD);
        assert_eq!(at(t, "oth"), F::BOLD | F::ITALIC);
        assert_eq!(at(t, "one"), F::STRIKETHROUGH);
        assert_eq!(at(t, "ode"), F::CODE);
        assert_eq!(at(t, "t_"), F::ITALIC);
        assert_eq!(at(t, " and"), F::NONE);
        // Just before the opening delimiter is outside the span.
        assert_eq!(at(t, "**bold"), F::NONE);
    }

    #[test]
    fn a_selection_is_styled_only_if_covered() {
        let t = "x **bold** y";
        let s = t.find("bold").unwrap();
        assert_eq!(active_format(t, 0, s..s + 4), F::BOLD);
        assert_eq!(active_format(t, 0, s - 2..s + 6), F::BOLD);
        assert_eq!(active_format(t, 0, 0..s + 4), F::NONE);
    }

    #[test]
    fn block_styles() {
        assert_eq!(at("## Title\n", "itle").heading(), 2);
        assert_eq!(at("Title\n=====\n", "itle").heading(), 1);
        assert_eq!(at("> quoted\n", "uoted"), F::BLOCKQUOTE);
        assert_eq!(at("> [!NOTE]\n> hi\n", "hi"), F::BLOCKQUOTE);
        assert_eq!(at("- a\n- b\n", "b"), F::BULLETED_LIST);
        assert_eq!(at("3. a\n4. b\n", "b"), F::NUMBERED_LIST);
        assert_eq!(
            at("- [ ] todo\n- [x] done\n", "done"),
            F::BULLETED_LIST | F::TASK_LIST
        );
        assert_eq!(at("```\n**x**\n```\n", "x"), F::CODE_BLOCK);
        // The innermost item decides the list kind.
        assert_eq!(at("1. a\n   - inner\n", "inner"), F::BULLETED_LIST);
        assert_eq!(at("1. a\n   - inner\n", "a"), F::NUMBERED_LIST);
        assert_eq!(at("- [ ] a\n  1. b\n", "b"), F::NUMBERED_LIST);
        let mut h = F::BLOCKQUOTE;
        h.set_heading(3);
        assert_eq!(at("> ### deep\n", "eep"), h);
    }

    #[test]
    fn offsets_are_document_offsets() {
        let block = "**b**";
        assert_eq!(active_format(block, 100, 102..102), F::BOLD);
        assert_eq!(active_format(block, 100, 2..2), F::NONE);
        assert_eq!(active_format(block, 100, 102..999), F::NONE);
        // Past the block: block styles still read at the start.
        assert_eq!(active_format("# **h**", 0, 3..99).heading(), 1);
        assert!(!active_format("# **h**", 0, 3..99).contains(F::BOLD));
        #[allow(clippy::reversed_empty_ranges)]
        let inverted = 103..102;
        assert_eq!(active_format(block, 100, inverted), F::NONE);
    }

    #[test]
    fn a_caret_in_leading_indentation_belongs_to_the_block() {
        // Found by the Neon review: pulldown-cmark starts these ranges
        // after the indent, so Home used to clear the state.
        assert_eq!(active_format("    code\n", 0, 0..0), F::CODE_BLOCK);
        assert_eq!(active_format("  # Title\n", 0, 1..1).heading(), 1);
        assert_eq!(active_format("  > quote\n", 0, 0..0), F::BLOCKQUOTE);
        assert_eq!(active_format("- a\n  - b\n", 0, 4..4), F::BULLETED_LIST);
    }

    #[test]
    fn touching_spans_are_not_one_span() {
        // Found by the Neon review: the flag must agree with what Bold
        // would toggle, which is one span.
        let t = "a **b**__c__ d";
        assert_eq!(active_format(t, 0, 2..12), F::NONE);
    }

    #[test]
    fn overflowing_offsets_give_no_flags() {
        assert_eq!(
            active_format("**a**", usize::MAX - 1, usize::MAX - 1..usize::MAX),
            F::NONE
        );
    }

    #[test]
    fn caret_at_the_end_of_the_document_keeps_the_heading() {
        let t = "# Title";
        assert_eq!(active_format(t, 0, 7..7).heading(), 1);
        // After the line break it is the next line, not the heading.
        let t = "# Title\n";
        assert_eq!(active_format(t, 0, 8..8).heading(), 0);
    }
}
