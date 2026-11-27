//! The formatting at the cursor, for the Ribbon's live state (PRD 4.5, 5).
//! Built from one top-level block of the block index, parsed alone with
//! pulldown-cmark (ADR-0003). Nothing here changes the text.

use crate::dialect_options;
use pulldown_cmark::{Event, Parser, Tag};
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

/// True if a block-level element spanning `r` holds position `p`. A range
/// that ends without a line break also holds its end (the caret after the
/// last character of the Document).
fn holds(text: &str, base: usize, r: &Range<usize>, p: usize) -> bool {
    r.start <= p
        && (p < r.end
            || (p == r.end
                && !text
                    .get(..r.end.saturating_sub(base))
                    .is_some_and(|t| t.ends_with('\n'))))
}

/// The formatting of `block`, one top-level block whose first byte is at
/// `base` in the Document, at selection `sel` (Document offsets).
///
/// Inline styles (bold, italic, strikethrough, inline code) are active when
/// the caret is strictly inside a styled span, delimiters included, or when
/// one span covers the whole selection; a selection running past the block
/// has none. Block styles (heading, quote, lists, code block) are read at
/// the selection's start; the list kind is that of the innermost item. A
/// selection starting outside the block, or an inverted one, gives no flags.
pub fn active_format(block: &str, base: usize, sel: Range<usize>) -> ActiveFormatFlags {
    let mut flags = ActiveFormatFlags::NONE;
    let end = base.saturating_add(block.len());
    if sel.start > sel.end || sel.start < base || sel.start > end {
        return flags;
    }
    let p = sel.start;
    let mut inline: [Vec<Range<usize>>; 4] = Default::default();
    // Open list items: (list is ordered, item range, is a task), and the
    // open lists' kinds.
    let mut lists: Vec<bool> = vec![];
    let mut items: Vec<(bool, Range<usize>, bool)> = vec![];
    // The innermost item holding `p`, found when it closes.
    let mut list_flags: Option<(usize, ActiveFormatFlags)> = None;
    for (ev, r) in Parser::new_ext(block, dialect_options()).into_offset_iter() {
        let r = r.start + base..r.end + base;
        match ev {
            Event::Start(tag) => match tag {
                Tag::Strong => inline[0].push(r),
                Tag::Emphasis => inline[1].push(r),
                Tag::Strikethrough => inline[2].push(r),
                Tag::Heading { level, .. } if holds(block, base, &r, p) => {
                    flags.set_heading(level as u8)
                }
                Tag::BlockQuote(_) if holds(block, base, &r, p) => {
                    flags.insert(ActiveFormatFlags::BLOCKQUOTE)
                }
                Tag::CodeBlock(_) if holds(block, base, &r, p) => {
                    flags.insert(ActiveFormatFlags::CODE_BLOCK)
                }
                Tag::List(start) => lists.push(start.is_some()),
                Tag::Item => items.push((lists.last().copied().unwrap_or(false), r, false)),
                _ => {}
            },
            Event::End(end) => match end {
                pulldown_cmark::TagEnd::List(_) => {
                    lists.pop();
                }
                pulldown_cmark::TagEnd::Item => {
                    if let Some((ordered, r, task)) = items.pop() {
                        let depth = items.len();
                        if holds(block, base, &r, p)
                            && list_flags.as_ref().is_none_or(|(d, _)| depth > *d)
                        {
                            let mut f = if ordered {
                                ActiveFormatFlags::NUMBERED_LIST
                            } else {
                                ActiveFormatFlags::BULLETED_LIST
                            };
                            if task {
                                f.insert(ActiveFormatFlags::TASK_LIST);
                            }
                            list_flags = Some((depth, f));
                        }
                    }
                }
                _ => {}
            },
            Event::Code(_) => inline[3].push(r),
            Event::TaskListMarker(_) => {
                if let Some(item) = items.last_mut() {
                    item.2 = true;
                }
            }
            _ => {}
        }
    }
    if let Some((_, f)) = list_flags {
        flags.insert(f);
    }
    let styles = [
        ActiveFormatFlags::BOLD,
        ActiveFormatFlags::ITALIC,
        ActiveFormatFlags::STRIKETHROUGH,
        ActiveFormatFlags::CODE,
    ];
    for (ranges, style) in inline.iter_mut().zip(styles) {
        if sel.end <= end && covers(ranges, &sel) {
            flags.insert(style);
        }
    }
    flags
}

/// True if the caret `sel` (empty) is strictly inside one of `ranges`, or
/// the selection lies within them once touching ranges are merged.
fn covers(ranges: &mut [Range<usize>], sel: &Range<usize>) -> bool {
    if sel.is_empty() {
        return ranges
            .iter()
            .any(|r| r.start < sel.start && sel.start < r.end);
    }
    ranges.sort_by_key(|r| r.start);
    let mut merged: Option<Range<usize>> = None;
    for r in ranges.iter() {
        match &mut merged {
            Some(m) if r.start <= m.end => m.end = m.end.max(r.end),
            _ => {
                if merged
                    .as_ref()
                    .is_some_and(|m| m.start <= sel.start && sel.end <= m.end)
                {
                    return true;
                }
                merged = Some(r.clone());
            }
        }
    }
    merged.is_some_and(|m| m.start <= sel.start && sel.end <= m.end)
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
    fn caret_at_the_end_of_the_document_keeps_the_heading() {
        let t = "# Title";
        assert_eq!(active_format(t, 0, 7..7).heading(), 1);
        // After the line break it is the next line, not the heading.
        let t = "# Title\n";
        assert_eq!(active_format(t, 0, 8..8).heading(), 0);
    }
}
