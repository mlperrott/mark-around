//! Dialect parser wrapper and top-level block index (ADR-0003).
//! Ranges are byte offsets into the text; the text is never re-serialized.

pub mod alerts;
pub mod commands;
pub mod continuation;
pub mod decorate;
pub mod format;
pub mod front_matter;
pub mod outline;
pub mod references;
pub mod tree;

pub use front_matter::{front_matter, FrontMatter, FrontMatterKind};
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
    /// YAML or TOML Front Matter: only ever the first block.
    FrontMatter(FrontMatterKind),
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub kind: BlockKind,
    pub range: Range<usize>,
}

/// The Dialect's parser options. They never include pulldown-cmark's
/// metadata blocks, which it would also find after a blank line anywhere:
/// Front Matter is found at the Document's start by [`front_matter`].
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
    /// Index `text`, a whole Document: its Front Matter, if any, then the
    /// blocks after it, parsed as a Document of their own would be.
    pub fn parse(text: &str) -> Self {
        let Some(fm) = front_matter(text) else {
            return Self::parse_fragment(text);
        };
        let base = fm.range.end;
        let mut blocks = vec![Block {
            kind: BlockKind::FrontMatter(fm.kind),
            range: fm.range,
        }];
        let rest = Self::parse_fragment(text.get(base..).unwrap_or_default());
        blocks.extend(rest.blocks.into_iter().map(|b| Block {
            kind: b.kind,
            range: b.range.start + base..b.range.end + base,
        }));
        Self { blocks }
    }

    /// Index `text`, which starts at a top-level block boundary but not
    /// necessarily at the Document's start: no Front Matter is looked for.
    fn parse_fragment(text: &str) -> Self {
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
        if self.front_matter_may_change(&slice, text_len, start, new_len) {
            *self = Self::parse(&full());
            return false;
        }
        if self.try_fast_reparse(&slice, start, removed, new_len) {
            return true;
        }
        if !self.try_window_reparse(&slice, text_len, start, removed.len(), new_len) {
            *self = Self::parse(&full());
        }
        false
    }

    /// Whether the edit that put `new_len` bytes at `start` may have made
    /// or moved Front Matter, whose closing fence may be any line below.
    /// Front Matter already there ends at its first closing fence: an edit
    /// after that cannot change it, and one in it is re-parsed from the
    /// start by the window. Otherwise Front Matter can appear only while
    /// the first line opens it and the second may be its first line, and
    /// then only if the edit touches those two lines or leaves a closing
    /// fence on a line it touched: no untouched line was one before, or
    /// Front Matter would have been there. Unsure, it says yes.
    fn front_matter_may_change(
        &self,
        slice: &impl Fn(Range<usize>) -> Option<String>,
        text_len: usize,
        start: usize,
        new_len: usize,
    ) -> bool {
        const HEAD: usize = 1024;
        // How far to look for the ends of the lines the edit touched.
        const LOOK: usize = 4096;
        if self
            .blocks
            .first()
            .is_some_and(|b| matches!(b.kind, BlockKind::FrontMatter(_)))
        {
            return false;
        }
        // The head, cut at a char boundary.
        let n = text_len.min(HEAD);
        let Some(head) = (n.saturating_sub(3)..=n).rev().find_map(|n| slice(0..n)) else {
            return true;
        };
        if !front_matter::may_open(head.as_bytes(), head.len() == text_len) {
            return false;
        }
        // The edit is below the first two lines: they are unchanged.
        let Some((c, third)) = front_matter::opening(head.as_bytes()) else {
            return true;
        };
        let Some(new_end) = start.checked_add(new_len).filter(|&e| e <= text_len) else {
            return true;
        };
        if start < third || new_len > 16 * LOOK {
            return true;
        }
        // The lines the edit touched, from `lo` to `hi`, each cut to a
        // char boundary inwards.
        let lo = start.saturating_sub(LOOK).max(third);
        let hi = new_end.saturating_add(LOOK).min(text_len);
        let Some((lo, lines)) = (0..4).find_map(|i| {
            (0..4).find_map(|j| {
                let r = lo + i..hi.saturating_sub(j);
                slice(r.clone()).map(|t| (r.start, t))
            })
        }) else {
            return true;
        };
        let (Some(a), Some(z)) = (start.checked_sub(lo), new_end.checked_sub(lo)) else {
            return true;
        };
        let bytes = lines.as_bytes();
        let line_start = match bytes
            .get(..a)
            .and_then(|b| b.iter().rposition(|&b| b == b'\n'))
        {
            Some(p) => p + 1,
            None if lo == third => 0,
            None => return true,
        };
        let line_end = match bytes
            .get(z..)
            .and_then(|b| b.iter().position(|&b| b == b'\n'))
        {
            Some(p) => z + p,
            None if lo + bytes.len() == text_len => bytes.len(),
            None => return true,
        };
        bytes.get(line_start..line_end).is_none_or(|t| {
            t.split(|&b| b == b'\n')
                .any(|l| front_matter::closer(l, c).is_some())
        })
    }

    /// Parse a window or block at `at`: the Document's start (where Front
    /// Matter may be) or elsewhere.
    fn parse_at(text: &str, at: usize) -> Self {
        if at == 0 {
            Self::parse(text)
        } else {
            Self::parse_fragment(text)
        }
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
            // Front Matter ends with its closing fence's line break, and
            // nothing after it can join it.
            let after_front_matter = matches!(prev.kind, BlockKind::FrontMatter(_))
                && s.checked_sub(1)
                    .and_then(|p| slice(p..s))
                    .is_some_and(|c| c == "\n");
            if after_front_matter || closes(prev.kind) && blank_first_line {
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
            let fresh = Self::parse_at(&window, s).blocks;
            // From the start, the window must hold any Front Matter whole:
            // its closing fence may lie after the window.
            if s == 0
                && !fresh
                    .first()
                    .is_some_and(|b| matches!(b.kind, BlockKind::FrontMatter(_)))
                && front_matter::may_open(window.as_bytes(), e == text_len)
            {
                return false;
            }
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
        if removed.contains(['\n', '\r']) || global(removed) {
            return false;
        }
        // Right after a CR, an edit without a line break can still make or
        // unmake one: it may part the CR from its LF, or join them.
        if start > 0 && slice(start - 1..start).as_deref() == Some("\r") {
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
        // Read only now: it may be long.
        let Some(inserted) = start.checked_add(new_len).and_then(|e| slice(start..e)) else {
            return false;
        };
        if inserted.contains(['\n', '\r']) || global(&inserted) {
            return false;
        }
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
            .map(|t| Self::parse_at(&t, s0).blocks)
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
        Tag::MetadataBlock(k) => BlockKind::FrontMatter((*k).into()),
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
            "+++\n",
            "...\n",
            "a: 1\n",
        ])
    }

    /// How a generated Document starts: often as Front Matter might.
    fn lead() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![
            "",
            "",
            "---\n",
            "+++\n",
            "---\na: 1\n",
            "\u{FEFF}",
            "\u{FEFF}---\n",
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
            lead in lead(),
            parts in prop::collection::vec(piece(), 1..30),
            a in 0usize..200, b in 0usize..8, ins in prop::collection::vec(piece(), 0..3),
        ) {
            let old: String = lead.to_string() + &parts.concat();
            let mut idx = BlockIndex::parse(&old);
            // Snap to char boundaries: a BOM lead is three bytes.
            let snap = |mut o: usize| {
                while !old.is_char_boundary(o) {
                    o -= 1;
                }
                o
            };
            let start = snap(a % (old.len() + 1));
            let end = snap((start + b).min(old.len())).max(start);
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
            "+++\n",
            "...\n",
            "a: 1\n",
        ])
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(3000)
        ))]
        #[test]
        fn line_break_edits_match_full(
            lead in lead(),
            parts in prop::collection::vec(big_piece(), 1..120),
            a in 0usize..2000, b in 0usize..20,
            ins in prop::collection::vec(big_piece(), 0..4),
        ) {
            let old: String = lead.to_string() + &parts.concat();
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

    /// Apply an edit through `reparse` and check it against a full parse.
    fn edit_matches_full(old: &str, start: usize, end: usize, ins: &str) -> BlockIndex {
        let mut idx = BlockIndex::parse(old);
        let mut new = old.to_string();
        new.replace_range(start..end, ins);
        idx.reparse(&new, start, &old[start..end], ins.len());
        let full = BlockIndex::parse(&new);
        assert_eq!(idx.blocks(), full.blocks(), "{old:?} -> {new:?}");
        idx
    }

    fn kinds(idx: &BlockIndex) -> Vec<BlockKind> {
        idx.blocks().iter().map(|b| b.kind).collect()
    }

    #[test]
    fn front_matter_is_the_first_block() {
        let yaml = FrontMatterKind::Yaml;
        let t = "---\nname: x\n---\n# Title\n";
        let idx = BlockIndex::parse(t);
        assert_eq!(
            kinds(&idx),
            [BlockKind::FrontMatter(yaml), BlockKind::Heading(1)]
        );
        assert_eq!(&t[idx.blocks()[0].range.clone()], "---\nname: x\n---\n");
        let t = "+++\na = 1\n+++\n\npara\n";
        assert_eq!(
            kinds(&BlockIndex::parse(t)),
            [
                BlockKind::FrontMatter(FrontMatterKind::Toml),
                BlockKind::Paragraph
            ]
        );
        let t = "---\r\na: 1\r\n...\r\ntext\r\n";
        let idx = BlockIndex::parse(t);
        assert_eq!(
            kinds(&idx),
            [BlockKind::FrontMatter(yaml), BlockKind::Paragraph]
        );
        assert_eq!(idx.blocks()[0].range, 0..t.find("text").unwrap());
        // Text right after the closing fence starts a block of its own.
        let t = "---\na: 1\n---\nbody\n---\n";
        assert_eq!(
            kinds(&BlockIndex::parse(t)),
            [BlockKind::FrontMatter(yaml), BlockKind::Heading(2)]
        );
    }

    #[test]
    fn front_matter_only_at_the_start_parses_as_before() {
        // Not at the start, these parse exactly as they always have: a
        // rule then a setext heading, or a paragraph then a heading.
        for (t, want) in [
            (
                "\n---\nname: x\n---\n",
                vec![BlockKind::Rule, BlockKind::Heading(2)],
            ),
            (
                "para\n\n---\nname: x\n---\n",
                vec![BlockKind::Paragraph, BlockKind::Rule, BlockKind::Heading(2)],
            ),
            (
                "para\n---\nname: x\n---\n",
                vec![BlockKind::Heading(2), BlockKind::Heading(2)],
            ),
            // An empty first line inside, or no closing fence.
            (
                "---\n\nname: x\n---\n",
                vec![BlockKind::Rule, BlockKind::Heading(2)],
            ),
            (
                "---\nname: x\n",
                vec![BlockKind::Rule, BlockKind::Paragraph],
            ),
            ("+++\na = 1\n", vec![BlockKind::Paragraph]),
        ] {
            assert_eq!(kinds(&BlockIndex::parse(t)), want, "{t:?}");
        }
        // Later front-matter-like blocks keep their old blocks.
        let t = "---\na: 1\n---\n\npara\n\n---\nb: 2\n---\n";
        assert_eq!(
            kinds(&BlockIndex::parse(t)),
            [
                BlockKind::FrontMatter(FrontMatterKind::Yaml),
                BlockKind::Paragraph,
                BlockKind::Rule,
                BlockKind::Heading(2)
            ]
        );
    }

    /// The fast path says no line moved, so an edit that parts a CRLF, or
    /// joins one, is not for it though it holds no line break.
    #[test]
    fn parting_or_joining_a_crlf_is_not_the_fast_path() {
        for (old, new, start, removed, len) in [
            ("a\r\nb\n\n# h\n", "a\rx\nb\n\n# h\n", 2, "", 1),
            ("a\rx\nb\n\n# h\n", "a\r\nb\n\n# h\n", 2, "x", 0),
        ] {
            let mut index = BlockIndex::parse(old);
            let fast = index.reparse_with(
                |r| new.get(r).map(str::to_owned),
                || new.to_owned(),
                new.len(),
                start,
                removed,
                len,
            );
            assert!(!fast, "{new:?}");
            assert_eq!(index.blocks(), BlockIndex::parse(new).blocks());
        }
    }

    #[test]
    fn typing_into_front_matter_reparses_it() {
        let mut doc = String::from("---\ntitle: x\ntags: [a]\n---\n\n");
        for i in 0..100 {
            doc.push_str(&format!("## H{i}\n\nPara {i}.\n\n"));
        }
        let at = doc.find("x\n").unwrap() + 1;
        let idx = edit_matches_full(&doc, at, at, "y");
        assert!(matches!(idx.blocks()[0].kind, BlockKind::FrontMatter(_)));
        // A new line inside, then one that closes it early.
        edit_matches_full(&doc, at, at, "\nmore: 2");
        let idx = edit_matches_full(&doc, at + 1, at + 1, "---\n");
        assert_eq!(&idx.blocks()[0].range.end, &(at + 5));
        // The window takes the edit; no full parse is needed.
        let (idx, new) = window_edit(&doc, at, at, "\nmore: 2").expect("window declined");
        assert_eq!(idx.blocks(), BlockIndex::parse(&new).blocks());
    }

    #[test]
    fn deleting_the_closing_fence_unmakes_front_matter() {
        let doc = "---\ntitle: x\n---\n\npara\n\n---\n\nend\n";
        let close = doc.find("\n---\n").unwrap() + 1;
        // The closing fence goes: the next `---` closes it instead.
        let idx = edit_matches_full(doc, close, close + 4, "");
        assert!(matches!(idx.blocks()[0].kind, BlockKind::FrontMatter(_)));
        // One dash goes: nothing closes it.
        let doc = "---\ntitle: x\n---\n\npara\n";
        let idx = edit_matches_full(doc, close, close + 1, "");
        assert_eq!(idx.blocks()[0].kind, BlockKind::Rule);
        // And typed back, it is Front Matter again.
        let new = doc.replacen("\n---\n", "\n--\n", 1);
        let idx = edit_matches_full(&new, close, close, "-");
        assert!(matches!(idx.blocks()[0].kind, BlockKind::FrontMatter(_)));
    }

    #[test]
    fn an_edit_far_below_can_close_front_matter() {
        // `..x` becomes `...`, closing Front Matter opened at the top.
        let doc = "---\ntitle\n\npara\n\n..x\n\nend\n";
        let at = doc.find("x\n").unwrap();
        let idx = edit_matches_full(doc, at, at + 1, ".");
        assert!(matches!(idx.blocks()[0].kind, BlockKind::FrontMatter(_)));
        // And the other way round.
        let doc = "---\ntitle\n\npara\n\n...\n\nend\n";
        let at = doc.find("...").unwrap();
        let idx = edit_matches_full(doc, at, at, "x");
        assert_eq!(idx.blocks()[0].kind, BlockKind::Rule);
    }

    /// A 50,000-line Document whose first line opens Front Matter that
    /// nothing closes.
    fn unclosed_front_matter_doc(c: char) -> String {
        let fence: String = std::iter::repeat_n(c, 3).collect();
        let mut doc = format!("{fence}\ntitle: x\n\n");
        while doc.len() < 5_000_000 {
            doc.push_str(
                "A paragraph line of text that runs on for a while to fill out a big Document.\n\n",
            );
        }
        doc
    }

    #[test]
    fn an_edit_below_unclosed_front_matter_takes_the_fast_path() {
        // Found by the Neon review: every edit parsed the whole Document.
        for c in ['-', '+'] {
            let old = unclosed_front_matter_doc(c);
            let at = old.len() / 2;
            let at = at + old[at..].find("text").unwrap();
            let mut idx = BlockIndex::parse(&old);
            let mut new = old.clone();
            new.insert(at, 'x');
            let fast = idx.reparse_with(
                |r| new.get(r).map(str::to_owned),
                || panic!("a full parse for a one-char edit"),
                new.len(),
                at,
                "",
                1,
            );
            assert!(fast, "{c}");
            assert_eq!(idx.blocks(), BlockIndex::parse(&new).blocks());
            // A line break too: the window, not a full parse.
            let mut idx = BlockIndex::parse(&old);
            let mut new = old.clone();
            new.insert(at, '\n');
            idx.reparse_with(
                |r| new.get(r).map(str::to_owned),
                || panic!("a full parse for a line break"),
                new.len(),
                at,
                "",
                1,
            );
            assert_eq!(idx.blocks(), BlockIndex::parse(&new).blocks());
        }
    }

    #[test]
    fn an_edit_that_makes_a_closing_fence_far_below_is_seen() {
        let old = unclosed_front_matter_doc('-');
        let at = old.len() / 2;
        let at = at + old[at..].find("A paragraph").unwrap();
        // A new line that closes it, typed whole or finished at its end.
        let idx = edit_matches_full(&old, at, at, "...\n\n");
        assert!(matches!(idx.blocks()[0].kind, BlockKind::FrontMatter(_)));
        let with_dots = format!("{}..\n{}", &old[..at], &old[at..]);
        let idx = edit_matches_full(&with_dots, at + 2, at + 2, ".");
        assert!(matches!(idx.blocks()[0].kind, BlockKind::FrontMatter(_)));
        // Joining lines can make one too.
        let joined = format!("{}--\n-\n{}", &old[..at], &old[at..]);
        let idx = edit_matches_full(&joined, at + 2, at + 3, "");
        assert!(matches!(idx.blocks()[0].kind, BlockKind::FrontMatter(_)));
        // Edits to the first two lines still count.
        let idx = edit_matches_full(&old, 4, 9, "");
        assert!(!matches!(idx.blocks()[0].kind, BlockKind::FrontMatter(_)));
    }

    /// How long a one-char edit below unclosed Front Matter takes:
    /// `cargo test --release -p markaround-syntax -- --ignored --nocapture
    /// time_edits_below_unclosed_front_matter`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn time_edits_below_unclosed_front_matter() {
        // The same Document without the opening fence is the baseline;
        // only the reparse is timed, not the insert into the String.
        let doc = unclosed_front_matter_doc('-');
        for text in [doc.clone(), doc.replacen("---\n", "\n", 1)] {
            let mut text = text;
            let mut idx = BlockIndex::parse(&text);
            let mut at = text.len() / 2;
            at += text[at..].find("text").unwrap();
            let n = 1000;
            let mut fast = 0;
            let mut spent = std::time::Duration::ZERO;
            for _ in 0..n {
                text.insert(at, 'x');
                let t = &text;
                let clock = std::time::Instant::now();
                fast += usize::from(idx.reparse_with(
                    |r| t.get(r).map(str::to_owned),
                    || t.clone(),
                    t.len(),
                    at,
                    "",
                    1,
                ));
                spent += clock.elapsed();
                at += 1;
            }
            let per = spent / n;
            println!("{:?}: {per:?} per edit, fast path {fast}/{n}", &text[..4]);
            assert_eq!(idx.blocks(), BlockIndex::parse(&text).blocks());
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
