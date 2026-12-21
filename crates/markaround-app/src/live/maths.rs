//! Finding the math on lines of its own, and keeping it as the text
//! changes, as `diagrams.rs` does Diagrams.

use super::*;

impl OnLines for MathBlock {
    fn lines(&mut self) -> &mut Range<usize> {
        &mut self.lines
    }
}

/// `$$` is within `bytes`: there may be math on lines of its own.
pub(super) fn says_dollars(bytes: impl Iterator<Item = u8>) -> bool {
    let mut last = 0;
    bytes
        .into_iter()
        .any(|b| std::mem::replace(&mut last, b) == b'$' && b == b'$')
}

/// A block of `kind` is or may hold a paragraph.
fn may_hold_math(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::MathBlock
            | BlockKind::Paragraph
            | BlockKind::BlockQuote
            | BlockKind::Alert
            | BlockKind::List
            | BlockKind::Footnote
    )
}

impl Editor {
    /// The math on lines of its own, in order, current with the buffer;
    /// none in Source Mode.
    pub(crate) fn maths(&mut self) -> &[MathBlock] {
        self.refresh_live();
        if !self.view.mode.rendered() {
            return &[];
        }
        &self.live.maths
    }

    /// The Document may hold math on lines of its own.
    fn says_dollars(&mut self) -> bool {
        let buffer = &self.buffer;
        *self
            .live
            .dollars
            .get_or_insert_with(|| says_dollars(buffer.bytes_from(0)))
    }

    /// Find it again after the block index changed, as `refresh_diagrams`.
    pub(super) fn refresh_maths(&mut self, edit: Option<(usize, usize, usize)>) {
        let old = std::mem::take(&mut self.live.maths);
        let spans = std::mem::take(&mut self.live.math_spans);
        if !self.says_dollars() {
            return;
        }
        let (mut new, spans) = self.look_again(&old, &spans, edit, may_hold_math, Self::maths_in);
        MathBlock::inherit(&mut new, &old);
        self.live.maths = new;
        self.live.math_spans = spans;
    }

    /// Follow an edit that changed no line breaks and no block kinds: only
    /// the block it is in may have gained or lost math.
    pub(super) fn move_maths(&mut self, edit: (usize, usize, usize)) {
        if !self.says_dollars() {
            return;
        }
        let (_, removed, len) = edit;
        let mut at = 0;
        let mut touched = vec![];
        for (i, s) in self.live.math_spans.iter_mut().enumerate() {
            match moved(&s.span, edit) {
                Some(span) => s.span = span,
                None => {
                    s.span.end = (s.span.end + len).saturating_sub(removed);
                    touched.push((i, at));
                }
            }
            at += s.count;
        }
        // The paragraph may be looked at for the first time: it was in a
        // Document without a `$$` until now.
        if touched.is_empty() && self.live.math_spans.is_empty() {
            return self.refresh_maths(None);
        }
        for (i, at) in touched.into_iter().rev() {
            let line = self.live.math_spans[i].line;
            let start = self.buffer.line_start(line);
            let block = self.live.blocks.blocks().iter();
            let mut block = block.skip_while(|b| b.range.end <= start);
            let Some(range) = block.next().map(|b| b.range.clone()) else {
                continue;
            };
            let mut new = self.maths_in(range);
            let count = std::mem::replace(&mut self.live.math_spans[i].count, new.len());
            let old = at..at + count;
            MathBlock::inherit(&mut new, &self.live.maths[old.clone()]);
            self.live.maths.splice(old, new);
        }
    }

    /// The math on lines of its own in the top-level block at `range`.
    fn maths_in(&mut self, range: Range<usize>) -> Vec<MathBlock> {
        let bytes = self.buffer.bytes_from(range.start);
        if !says_dollars(bytes.take(range.len())) {
            return vec![];
        }
        self.decorate_blocks(std::slice::from_ref(&range));
        let Some(d) = self.live.decos.get(&range.start) else {
            return vec![];
        };
        let maths = d.maths.iter();
        maths
            .filter_map(|m| MathBlock::of(m, d, &self.buffer))
            .collect()
    }
}
