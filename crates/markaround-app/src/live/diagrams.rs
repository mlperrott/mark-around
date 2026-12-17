//! Finding the Diagrams in the text, and keeping them as it changes.

use super::*;

/// A top-level block that may hold Diagrams, as last looked at.
pub(super) struct DiagramSpan {
    /// From the start of its first line.
    pub(super) span: Range<usize>,
    pub(super) line: usize,
    /// How many of the Document's Diagrams are in it.
    diagrams: usize,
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

/// `b` is Front Matter or may hold fenced code: a cheap look, since
/// decorating a block reads all of it, and one list may be a whole 5 MB
/// Document. `fenced` remembers what each list or quote was found to hold.
pub(super) fn may_hold_fence(
    b: &markaround_syntax::Block,
    buffer: &Buffer,
    fenced: &mut HashMap<usize, bool>,
) -> bool {
    match b.kind {
        BlockKind::FrontMatter(_) => true,
        // Indented code has no fence to open it.
        BlockKind::CodeBlock => buffer
            .bytes_from(b.range.start)
            .find(|c| !matches!(c, b' ' | b'\t'))
            .is_some_and(|c| matches!(c, b'`' | b'~')),
        BlockKind::BlockQuote | BlockKind::Alert | BlockKind::List | BlockKind::Footnote => {
            *fenced.entry(b.range.start).or_insert_with(|| {
                buffer
                    .slice(b.range.clone())
                    .is_some_and(|t| t.contains("```") || t.contains("~~~"))
            })
        }
        _ => false,
    }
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
        // By where each is now: its end, its line before and its Diagrams.
        let mut kept = HashMap::new();
        let mut i = 0;
        for s in &old_spans {
            let its = old.get(i..i + s.diagrams).unwrap_or_default();
            i += s.diagrams;
            if let Some(now) = edit.and_then(|e| moved(&s.span, e)) {
                kept.insert(now.start, (now.end, s.line, its));
            }
        }
        let blocks: Vec<Range<usize>> = self
            .live
            .blocks
            .blocks()
            .iter()
            .filter(|b| may_hold_diagram(b.kind))
            .map(|b| b.range.clone())
            .collect();
        let mut new = vec![];
        for b in blocks {
            let line = self.buffer.line_of(b.start);
            let span = self.buffer.line_start(line)..b.end;
            let had = new.len();
            match kept.get(&span.start).filter(|k| k.0 == span.end) {
                Some((_, was, its)) => new.extend(its.iter().cloned().map(|mut d| {
                    d.lines = d.lines.start - was + line..d.lines.end - was + line;
                    d
                })),
                None => new.extend(self.diagrams_in(b)),
            }
            self.live.diagram_spans.push(DiagramSpan {
                span,
                line,
                diagrams: new.len() - had,
            });
        }
        DiagramBlock::inherit(&mut new, &old);
        self.live.diagrams = new;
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
