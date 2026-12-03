//! Dialect parser wrapper and top-level block index (ADR-0003).
//! Ranges are byte offsets into the text; the text is never re-serialized.

pub mod commands;
pub mod decorate;
pub mod format;
pub mod outline;
pub mod tree;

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
            text.len(),
            start,
            removed,
            new_len,
        );
    }

    /// Like [`reparse`](Self::reparse), but reads the new text through
    /// `slice` (a byte range, `None` if invalid) and only builds the `full`
    /// text when it must parse everything. `text_len` is the new text's
    /// length. Returns true when the single-block fast path was taken:
    /// block kinds and line structure are then unchanged.
    ///
    /// Edits the fast path can't take (line breaks, several blocks) re-parse
    /// a window between safe block boundaries around the edit, so the cost
    /// does not grow with the document; a full parse is the last resort.
    pub fn reparse_with(
        &mut self,
        slice: impl Fn(Range<usize>) -> Option<String>,
        full: impl FnOnce() -> String,
        text_len: usize,
        start: usize,
        removed: &str,
        new_len: usize,
    ) -> bool {
        if self.try_fast_reparse(&slice, start, removed, new_len) {
            return true;
        }
        if !self.try_window_reparse(&slice, text_len, start, removed.len(), new_len) {
            *self = Self::parse(&full());
        }
        false
    }

    /// Re-parse only the blocks around an edit. The window runs from a
    /// boundary `s` before the edit to a boundary `e` after it, where the
    /// parser's state is known to be closed: an untouched blank line lies
    /// between the window and its neighbours, and nothing on either side can
    /// continue across a blank line (lists, indented code, footnotes, HTML,
    /// unclosed fences). Parsed alone, the window then gives exactly the
    /// blocks a full parse would, and the blocks outside it only shift.
    fn try_window_reparse(
        &mut self,
        slice: &impl Fn(Range<usize>) -> Option<String>,
        text_len: usize,
        start: usize,
        old_len: usize,
        new_len: usize,
    ) -> bool {
        const MAX_STEPS: usize = 8;
        let n = self.blocks.len();
        // Offsets come from the caller: refuse any that overflow or overrun.
        let (Some(old_end), Some(new_end)) =
            (start.checked_add(old_len), start.checked_add(new_len))
        else {
            return false;
        };
        if new_end > text_len {
            return false;
        }
        // Only blocks at or after `old_end` are shifted, so `o >= old_len`.
        let shift = |o: usize| (o - old_len) + new_len;
        // Blocks that close at a blank line and absorb nothing after it.
        let closes = |k: BlockKind| {
            matches!(
                k,
                BlockKind::Paragraph
                    | BlockKind::Heading(_)
                    | BlockKind::Rule
                    | BlockKind::Table
                    | BlockKind::BlockQuote
                    | BlockKind::Alert
            )
        };
        let continues = |k: BlockKind| matches!(k, BlockKind::List | BlockKind::Footnote);

        // Start: after block `keep - 1`, which must close, followed by an
        // untouched blank line before the edit.
        let first = self.blocks.partition_point(|b| b.range.end <= start);
        let mut found = None;
        for keep in (first.saturating_sub(MAX_STEPS)..=first).rev() {
            if keep == 0 {
                found = Some((0, 0));
                break;
            }
            let prev = &self.blocks[keep - 1];
            let s = prev.range.end;
            let Some(gap) = slice(s..start) else {
                return false;
            };
            let blank_first_line = gap
                .find('\n')
                .and_then(|p| gap.get(..p))
                .is_some_and(is_blank);
            if closes(prev.kind) && blank_first_line {
                found = Some((keep, s));
                break;
            }
        }
        let Some((keep, s)) = found else { return false };

        // End: before old block `k`, after an untouched blank line, with the
        // window's last block closed before that line.
        let k0 = self.blocks.partition_point(|b| b.range.start < old_end);
        for k in k0..=(k0 + MAX_STEPS).min(n) {
            let e = if k < n {
                shift(self.blocks[k].range.start)
            } else {
                text_len
            };
            if e < new_end || e < s {
                return false;
            }
            let Some(window) = slice(s..e) else {
                return false;
            };
            let fresh = Self::parse(&window).blocks;
            let ok = k == n || {
                let after_edit = window.get(new_end - s..).unwrap_or("");
                // The line before `e`, wholly after the edit, is blank.
                let blank_at = after_edit.strip_suffix('\n').and_then(|body| {
                    let p = body.rfind('\n')?;
                    let line = body.get(p + 1..)?;
                    is_blank(line).then_some(new_end + p + 1)
                });
                // The first char at `e`, which may be up to 4 bytes long.
                let next_starts_flush = (1..=4)
                    .find_map(|len| e.checked_add(len).and_then(|end| slice(e..end)))
                    .is_some_and(|c| !c.starts_with([' ', '\t']));
                let last = fresh.last();
                blank_at.is_some_and(|b| last.is_none_or(|l| s + l.range.end <= b))
                    && next_starts_flush
                    && !(last.is_some_and(|l| continues(l.kind)) && continues(self.blocks[k].kind))
            };
            if ok {
                let tail: Vec<Block> = self.blocks[k..]
                    .iter()
                    .map(|b| Block {
                        kind: b.kind,
                        range: shift(b.range.start)..shift(b.range.end),
                    })
                    .collect();
                self.blocks.truncate(keep);
                self.blocks.extend(fresh.into_iter().map(|b| Block {
                    kind: b.kind,
                    range: b.range.start + s..b.range.end + s,
                }));
                self.blocks.extend(tail);
                return true;
            }
        }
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
        let Some(old_end) = start.checked_add(old_len) else {
            return false;
        };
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
            .position(|b| b.range.start < start && old_end < b.range.end)
        else {
            return false;
        };
        let b = &self.blocks[i];
        // A whole whitespace-only line lies between new-text offsets `a`
        // and `z`. Touching ranges, or only indentation between them, is
        // not enough to keep two blocks apart.
        let blank_between = |a: usize, z: usize| {
            a <= z
                && slice(a..z).is_some_and(|gap| {
                    let mut lines: Vec<&str> = gap.split('\n').collect();
                    lines.pop(); // the last piece is not a whole line
                    lines.iter().any(|l| is_blank(l))
                })
        };
        // A paragraph directly followed by another block can change what
        // that block is (e.g. it becomes a table header), so only take the
        // fast path when a blank line separates them.
        let adjacent = self
            .blocks
            .get(i + 1)
            .is_some_and(|n| !blank_between(shift(b.range.end), shift(n.range.start)));
        // Likewise a preceding block can absorb this one (a list or footnote
        // continuing into indented lines).
        let prev_adjacent = i > 0 && !blank_between(self.blocks[i - 1].range.end, b.range.start);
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

/// A CommonMark blank line: only spaces and tabs (and a CR before the LF).
/// Unicode whitespace such as NBSP is content, so `str::trim` won't do.
fn is_blank(line: &str) -> bool {
    line.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\r'))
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

    /// Apply an edit with the window path alone; `None` if it declined.
    fn window_edit(old: &str, start: usize, end: usize, ins: &str) -> Option<(BlockIndex, String)> {
        let mut idx = BlockIndex::parse(old);
        let mut new = old.to_string();
        new.replace_range(start..end, ins);
        let ok = idx.try_window_reparse(
            &|r| new.get(r).map(str::to_owned),
            new.len(),
            start,
            end - start,
            ins.len(),
        );
        ok.then_some((idx, new))
    }

    #[test]
    fn window_reparse_handles_line_breaks_locally() {
        let mut doc = String::new();
        for i in 0..200 {
            doc.push_str(&format!("## H{i}\n\nPara {i} with **bold**.\n\n"));
        }
        let at = doc.find("Para 100").unwrap() + 4;
        // Enter in the middle of a paragraph, then a new heading, then a
        // deleted line break joining two blocks.
        for (start, end, ins) in [
            (at, at, "\n"),
            (at, at, "\n\n# New\n\n"),
            (at - 6, at - 4, ""),
        ] {
            let (idx, new) = window_edit(&doc, start, end, ins)
                .unwrap_or_else(|| panic!("window declined {start}..{end} {ins:?}"));
            assert_eq!(idx.blocks(), BlockIndex::parse(&new).blocks());
        }
    }

    #[test]
    fn window_reparse_declines_unsafe_boundaries() {
        // An edit right after a list could join it; the window must step
        // past the list or decline, never mis-split it.
        let doc = "para\n\n- a\n- b\n\n  more\n\nend\n";
        let at = doc.find("  more").unwrap();
        for ins in ["- c\n", "x", "\n"] {
            if let Some((idx, new)) = window_edit(doc, at, at, ins) {
                assert_eq!(idx.blocks(), BlockIndex::parse(&new).blocks(), "{ins:?}");
            }
        }
    }

    fn big_piece() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![
            "# h\n",
            "text",
            " w",
            "\n",
            "\n\n",
            "\r\n",
            "- ",
            "  ",
            "    ",
            "> ",
            "1. ",
            "```\n",
            "~~~\n",
            "| a | b |\n",
            "|---|---|\n",
            "---\n",
            "===\n",
            "$$\n",
            "[^1]: ",
            "<div>\n",
            "<!--\n",
            "-->\n",
            "\t",
            "para\n\n",
            "\u{a0}\n",
            "[a]:\n",
            "日本",
            "é\n\n",
        ])
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(3000)
        ))]
        #[test]
        fn line_break_edits_match_full(
            parts in prop::collection::vec(big_piece(), 1..120),
            a in 0usize..2000, b in 0usize..20,
            ins in prop::collection::vec(big_piece(), 0..4),
        ) {
            let old: String = parts.concat();
            // Snap to char boundaries: the pieces include multi-byte text.
            let snap = |mut o: usize| {
                while !old.is_char_boundary(o) {
                    o -= 1;
                }
                o
            };
            let start = snap(a % (old.len() + 1));
            let end = snap((start + b).min(old.len())).max(start);
            let ins: String = ins.concat();
            let mut idx = BlockIndex::parse(&old);
            let mut new = old.clone();
            new.replace_range(start..end, &ins);
            idx.reparse(&new, start, &old[start..end], ins.len());
            let full = BlockIndex::parse(&new);
            prop_assert_eq!(idx.blocks(), full.blocks());
        }
    }

    #[test]
    fn unicode_whitespace_is_not_a_blank_line() {
        // Found by the Neon review: an NBSP line is a link destination, so
        // the list continues through it.
        let old = "p\n\nx\n\n[a]:\n\u{a0}\nb\n";
        let mut idx = BlockIndex::parse(old);
        let new = old.replacen('x', "- a\n", 1);
        idx.reparse(&new, 3, "x", 4);
        assert_eq!(idx.blocks(), BlockIndex::parse(&new).blocks());
    }

    #[test]
    fn window_reparse_works_on_non_ascii_text() {
        let mut doc = String::new();
        for i in 0..30 {
            doc.push_str(&format!("日本語パラグラフ {i}\n\n"));
        }
        let at = doc.find("パラグラフ 10").unwrap();
        let (idx, new) = window_edit(&doc, at, at, "\n").expect("window declined");
        assert_eq!(idx.blocks(), BlockIndex::parse(&new).blocks());
    }

    #[test]
    fn overflowing_offsets_are_refused() {
        let s = "a\n\nb\n";
        for (start, removed, len) in [
            (usize::MAX, "\n", 0),
            (usize::MAX, "", 1),
            (usize::MAX, "x", 0),
            (99, "", 1),
        ] {
            let mut idx = BlockIndex::parse(s);
            // Falls back to a full parse rather than panicking.
            idx.reparse_with(
                |r| s.get(r).map(str::to_owned),
                || s.into(),
                s.len(),
                start,
                removed,
                len,
            );
            assert_eq!(idx.blocks(), BlockIndex::parse(s).blocks());
        }
    }

    #[test]
    fn fast_path_needs_a_blank_line_before_the_block() {
        // Found by the 3M soak: only indentation separates the footnote and
        // the paragraph, so the edit lets the footnote absorb it.
        let old = "[^1]: > \ttext w# h\n===\n  | a | b |\n    > |---|---|\n\n\n";
        let mut idx = BlockIndex::parse(old);
        let new = format!("{}{}", &old[..37], &old[45..]);
        idx.reparse(&new, 37, &old[37..45], 0);
        assert_eq!(idx.blocks(), BlockIndex::parse(&new).blocks());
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
