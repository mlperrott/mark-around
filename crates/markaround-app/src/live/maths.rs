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

/// More `$$` than this, and every block that may hold math is looked at.
const MANY: usize = 1 << 16;

/// Where the Document says `$$`: the offset of each `$` followed by
/// another. Only a block that says it may hold math on lines of its own,
/// so an edit looks at those, not at every paragraph of a long Document.
#[derive(Debug, Default, PartialEq)]
pub(crate) enum Dollars {
    /// Not read yet.
    #[default]
    Unknown,
    At(Vec<usize>),
    /// Too many to keep.
    Many,
}

impl Dollars {
    fn read(bytes: impl Iterator<Item = u8>, from: usize) -> Vec<usize> {
        let mut last = 0;
        let pairs = bytes.enumerate().filter(|&(_, b)| {
            let pair = last == b'$' && b == b'$';
            last = b;
            pair
        });
        // Each pair as where its first `$` is.
        pairs.map(|(i, _)| from + i - 1).collect()
    }

    fn known(&mut self, buffer: &Buffer) -> &Self {
        if *self == Dollars::Unknown {
            let at = Self::read(buffer.bytes_from(0), 0);
            *self = if at.len() > MANY {
                Dollars::Many
            } else {
                Dollars::At(at)
            };
        }
        self
    }

    /// Follow `len` bytes put at `start` in `buffer` for `removed`.
    pub(super) fn edited(&mut self, buffer: &Buffer, start: usize, removed: usize, len: usize) {
        let Dollars::At(at) = self else { return };
        // A pair with a byte that went, from the one before the edit on.
        let cut = start.saturating_sub(1);
        let gone = at.partition_point(|&p| p < cut)..at.partition_point(|&p| p < start + removed);
        let i = gone.start;
        at.drain(gone);
        for p in &mut at[i..] {
            *p = *p - removed + len;
        }
        // Pairs starting before the edit's end; those after it were kept.
        let near = buffer.bytes_from(cut).take(start + len + 1 - cut);
        let mut new = Self::read(near, cut);
        new.retain(|&p| p < start + len);
        at.splice(i..i, new);
        if at.len() > MANY {
            *self = Dollars::Many;
        }
    }

    /// `range` says `$$`.
    fn within(&self, range: &Range<usize>) -> bool {
        match self {
            Dollars::At(at) => {
                let i = at.partition_point(|&p| p < range.start);
                at.get(i).is_some_and(|&p| p + 1 < range.end)
            }
            _ => true,
        }
    }

    fn any(&self) -> bool {
        match self {
            Dollars::At(at) => !at.is_empty(),
            _ => true,
        }
    }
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
        self.live.dollars.known(&self.buffer).any()
    }

    /// Find it again after the block index changed, as `refresh_diagrams`.
    pub(super) fn refresh_maths(&mut self, edit: Option<(usize, usize, usize)>) {
        let old = std::mem::take(&mut self.live.maths);
        let spans = std::mem::take(&mut self.live.math_spans);
        if !self.says_dollars() {
            return;
        }
        let dollars = &self.live.dollars;
        let blocks = self.live.blocks.blocks().iter();
        let blocks = blocks.filter(|b| may_hold_math(b.kind) && dollars.within(&b.range));
        let blocks = blocks.map(|b| b.range.clone()).collect();
        let (mut new, spans) = self.look_again(&old, &spans, edit, blocks, Self::maths_in);
        MathBlock::inherit(&mut new, &old);
        self.live.maths = new;
        self.live.math_spans = spans;
    }

    /// Follow an edit that changed no line breaks and no block kinds: only
    /// the block it is in may have gained or lost math.
    pub(super) fn move_maths(&mut self, edit: (usize, usize, usize)) {
        if !self.says_dollars() {
            // Kept, they would not move with the edits until it says so again.
            self.live.maths.clear();
            self.live.math_spans.clear();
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
        // A block that said no `$$` until now has no span yet.
        if touched.is_empty() {
            self.first_dollars(edit.0);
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

    /// Look at the top-level block at `at` for the first time, if it now
    /// says `$$`.
    fn first_dollars(&mut self, at: usize) {
        let blocks = self.live.blocks.blocks();
        let i = blocks.partition_point(|b| b.range.end <= at);
        let Some(b) = blocks.get(i).filter(|b| b.range.start <= at) else {
            return;
        };
        let range = b.range.clone();
        if !may_hold_math(b.kind) || !self.live.dollars.within(&range) {
            return;
        }
        let line = self.buffer.line_of(range.start);
        let span = self.buffer.line_start(line)..range.end;
        let spans = &self.live.math_spans;
        let i = spans.partition_point(|s| s.span.start < span.start);
        let at: usize = spans[..i].iter().map(|s| s.count).sum();
        let new = self.maths_in(range);
        let count = new.len();
        self.live.maths.splice(at..at, new);
        self.live
            .math_spans
            .insert(i, PictureSpan { span, line, count });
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

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// Edits keep where the Document says `$$` as reading it afresh.
        #[test]
        fn dollars_follow_edits(
            text in "[$a\n]{0,40}",
            edits in proptest::collection::vec((0usize..60, 0usize..6, "[$a\n]{0,6}"), 1..8),
        ) {
            let mut buffer = Buffer::open(text.as_bytes()).unwrap();
            let mut dollars = Dollars::default();
            dollars.known(&buffer);
            for (at, gone, with) in edits {
                let len = buffer.len_bytes();
                let at = at.min(len);
                let gone = gone.min(len - at);
                buffer.replace(at..at + gone, &with).unwrap();
                dollars.edited(&buffer, at, gone, with.len());
                let fresh = Dollars::At(Dollars::read(buffer.bytes_from(0), 0));
                prop_assert_eq!(&dollars, &fresh, "{:?}", buffer.text());
            }
        }
    }
}
