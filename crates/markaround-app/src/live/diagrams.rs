//! Finding the Diagrams in the text, and keeping them as it changes.

use super::*;

/// A top-level block that may hold Diagrams, or math on lines of its own, as
/// last looked at.
pub(super) struct PictureSpan {
    /// From the start of its first line.
    pub(super) span: Range<usize>,
    pub(super) line: usize,
    /// How many of the Document's are in it.
    pub(super) count: usize,
}

/// What stands on lines of its own.
pub(super) trait OnLines: Clone {
    fn lines(&mut self) -> &mut Range<usize>;
}

impl OnLines for DiagramBlock {
    fn lines(&mut self) -> &mut Range<usize> {
        &mut self.lines
    }
}

/// A block of `kind` is or may hold a fenced code block.
fn may_hold_diagram(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::CodeBlock
            | BlockKind::BlockQuote
            | BlockKind::Alert
            | BlockKind::List
            | BlockKind::Footnote
    )
}

impl Editor {
    /// The Diagrams, in order, current with the buffer; none in Source
    /// Mode.
    pub(crate) fn diagrams(&mut self) -> &[DiagramBlock] {
        self.refresh_live();
        if !self.view.mode.rendered() {
            return &[];
        }
        &self.live.diagrams
    }

    /// The Document may hold a Diagram: it says "mermaid" somewhere.
    fn says_mermaid(&mut self) -> bool {
        let buffer = &self.buffer;
        *self
            .live
            .mermaid
            .get_or_insert_with(|| names_mermaid(buffer.bytes_from(0)))
    }

    /// Find the Diagrams again after the block index changed. With `edit`,
    /// a block it did not touch that is found again where it should be
    /// keeps those it had; any other is looked at.
    pub(super) fn refresh_diagrams(&mut self, edit: Option<(usize, usize, usize)>) {
        let old = std::mem::take(&mut self.live.diagrams);
        let old_spans = std::mem::take(&mut self.live.diagram_spans);
        if !self.says_mermaid() {
            return;
        }
        let (mut new, spans) =
            self.look_again(&old, &old_spans, edit, may_hold_diagram, Self::diagrams_in);
        self.live.diagram_spans = spans;
        DiagramBlock::inherit(&mut new, &old);
        self.live.diagrams = new;
    }

    /// What `find` finds in each top-level block that `may_hold` any, after
    /// the block index changed: a block `edit` did not touch keeps what it
    /// had among `old`, found in `old_spans`.
    pub(super) fn look_again<T: OnLines>(
        &mut self,
        old: &[T],
        old_spans: &[PictureSpan],
        edit: Option<(usize, usize, usize)>,
        may_hold: fn(BlockKind) -> bool,
        find: fn(&mut Self, Range<usize>) -> Vec<T>,
    ) -> (Vec<T>, Vec<PictureSpan>) {
        // By where each is now: its end, its line before and what it had.
        let mut kept = HashMap::new();
        let mut i = 0;
        for s in old_spans {
            let its = old.get(i..i + s.count).unwrap_or_default();
            i += s.count;
            if let Some(now) = edit.and_then(|e| moved(&s.span, e)) {
                kept.insert(now.start, (now.end, s.line, its));
            }
        }
        let blocks: Vec<Range<usize>> = self
            .live
            .blocks
            .blocks()
            .iter()
            .filter(|b| may_hold(b.kind))
            .map(|b| b.range.clone())
            .collect();
        let (mut new, mut spans) = (vec![], vec![]);
        for b in blocks {
            let line = self.buffer.line_of(b.start);
            let span = self.buffer.line_start(line)..b.end;
            let had = new.len();
            match kept.get(&span.start).filter(|k| k.0 == span.end) {
                Some((_, was, its)) => new.extend(its.iter().cloned().map(|mut d| {
                    let l = d.lines();
                    *l = l.start - was + line..l.end - was + line;
                    d
                })),
                None => new.extend(find(self, b)),
            }
            spans.push(PictureSpan {
                span,
                line,
                count: new.len() - had,
            });
        }
        (new, spans)
    }

    /// The Diagrams in the top-level block at `range`.
    fn diagrams_in(&mut self, range: Range<usize>) -> Vec<DiagramBlock> {
        #[cfg(test)]
        {
            self.live.diagram_scans += 1;
        }
        let bytes = self.buffer.bytes_from(range.start);
        if !names_mermaid(bytes.take(range.len())) {
            return vec![];
        }
        self.decorate_blocks(std::slice::from_ref(&range));
        let Some(d) = self.live.decos.get(&range.start) else {
            return vec![];
        };
        d.fences
            .iter()
            .filter_map(|f| DiagramBlock::of(f, d, &self.buffer))
            .collect()
    }
}
