//! Live Preview state: the View Mode, the block index kept current as the
//! text changes (ADR-0003), decorations per visible block, and the line
//! geometry that headings make uneven.

use crate::geometry::Geometry;
use crate::preview::{Cursor, LineView};
use crate::{Editor, LINE_H};
use markaround_syntax::decorate::{decorate, Decorations};
use markaround_syntax::{BlockIndex, BlockKind};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ViewMode {
    Live,
    Source,
}

impl ViewMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            ViewMode::Live => "Live Preview",
            ViewMode::Source => "Source Mode",
        }
    }
}

/// Font and line-height scale for a heading level.
pub(crate) fn heading_scale(level: Option<u8>) -> f32 {
    match level {
        Some(1) => 1.6,
        Some(2) => 1.4,
        Some(3) => 1.2,
        Some(4) => 1.1,
        _ => 1.0,
    }
}

pub(crate) struct LiveState {
    pub mode: ViewMode,
    blocks: BlockIndex,
    /// Edits not yet applied to `blocks`, as (start, removed, inserted
    /// length). `None` means the next update must parse everything.
    pending: Option<Vec<(usize, String, usize)>>,
    /// Decorations by block start; cleared on every edit.
    decos: HashMap<usize, Decorations>,
    geometry: Geometry,
    fresh: bool,
}

impl LiveState {
    pub(crate) fn new(mode: ViewMode) -> Self {
        Self {
            mode,
            blocks: BlockIndex::default(),
            pending: None,
            decos: HashMap::new(),
            geometry: Geometry::uniform(LINE_H),
            fresh: false,
        }
    }

    /// Record a replacement so the block index can be patched rather than
    /// rebuilt.
    pub(crate) fn note_edit(&mut self, start: usize, removed: String, inserted_len: usize) {
        if let Some(p) = &mut self.pending {
            p.push((start, removed, inserted_len));
        }
        self.decos.clear();
        self.fresh = false;
    }

    /// The text changed in a way not described by one edit (undo, redo, a
    /// cancelled composition, a mode switch).
    pub(crate) fn reset(&mut self) {
        self.pending = None;
        self.decos.clear();
        self.fresh = false;
    }
}

impl Editor {
    pub(crate) fn geometry(&mut self) -> &Geometry {
        self.refresh_live();
        &self.live.geometry
    }

    /// Bring the block index and geometry up to date with the buffer.
    fn refresh_live(&mut self) {
        if self.live.fresh {
            return;
        }
        self.live.fresh = true;
        if self.live.mode == ViewMode::Source {
            // Nothing to maintain; parse from scratch on switching back.
            self.live.pending = None;
            self.live.geometry = Geometry::uniform(LINE_H);
            return;
        }
        let text = self.buffer.text();
        match self.live.pending.take().as_deref() {
            Some([]) => {}
            Some([(start, removed, len)]) => self.live.blocks.reparse(&text, *start, removed, *len),
            _ => self.live.blocks = BlockIndex::parse(&text),
        }
        self.live.pending = Some(vec![]);
        let mut tall = vec![];
        for b in self.live.blocks.blocks() {
            let BlockKind::Heading(level) = b.kind else {
                continue;
            };
            let h = LINE_H * heading_scale(Some(level));
            let first = self.buffer.line_of(b.range.start);
            let mut last = self
                .buffer
                .line_of(b.range.end.saturating_sub(1).max(b.range.start));
            // A setext underline is drawn at normal height.
            let underline = self.buffer.line_text(last);
            if last > first && underline.trim().starts_with(['=', '-']) {
                last -= 1;
            }
            tall.extend((first..=last).map(|l| (l, h)));
        }
        self.live.geometry = Geometry::new(LINE_H, tall);
    }

    /// How `line` is drawn in the current View Mode.
    pub(crate) fn line_view(&mut self, line: usize) -> LineView {
        let text = self.buffer.line_text(line);
        if self.live.mode == ViewMode::Source {
            return LineView::source(&text);
        }
        self.refresh_live();
        let start = self.buffer.line_start(line);
        let end = start + text.len();
        let blocks = self.live.blocks.blocks();
        let i = blocks.partition_point(|b| b.range.end <= start);
        let ranges: Vec<_> = blocks[i..]
            .iter()
            .take_while(|b| b.range.start <= end)
            .map(|b| b.range.clone())
            .collect();
        for r in &ranges {
            if !self.live.decos.contains_key(&r.start) {
                let d = self
                    .buffer
                    .slice(r.clone())
                    .map(|t| decorate(&t, r.start))
                    .unwrap_or_default();
                self.live.decos.insert(r.start, d);
            }
        }
        let decos: Vec<&Decorations> = ranges
            .iter()
            .filter_map(|r| self.live.decos.get(&r.start))
            .collect();
        let cur = Cursor {
            caret: self.caret,
            sel: self.sel(),
        };
        LineView::live(&text, start, &decos, &cur)
    }

    pub(crate) fn toggle_view_mode(&mut self) {
        self.live.mode = match self.live.mode {
            ViewMode::Live => ViewMode::Source,
            ViewMode::Source => ViewMode::Live,
        };
        self.live.reset();
        self.layout = None;
        self.follow_caret = true;
    }
}
