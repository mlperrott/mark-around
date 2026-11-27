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

/// What the block index needs to catch up with the buffer.
enum Pending {
    Clean,
    /// One replacement: (start, removed text, inserted length).
    One(usize, String, usize),
    /// Anything else: parse everything.
    Full,
}

/// Decorations kept for at most this many blocks; scrolling a long
/// Document must not keep every block's decorations alive.
const DECO_CACHE: usize = 512;

pub(crate) struct LiveState {
    pub mode: ViewMode,
    blocks: BlockIndex,
    pending: Pending,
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
            pending: Pending::Full,
            decos: HashMap::new(),
            geometry: Geometry::uniform(LINE_H),
            fresh: false,
        }
    }

    /// Record a replacement so the block index can be patched rather than
    /// rebuilt.
    pub(crate) fn note_edit(&mut self, start: usize, removed: String, inserted_len: usize) {
        self.pending = match self.pending {
            Pending::Clean => Pending::One(start, removed, inserted_len),
            _ => Pending::Full,
        };
        self.decos.clear();
        self.fresh = false;
    }

    /// The text changed in a way not described by one edit (undo, redo, a
    /// cancelled composition, a mode switch).
    pub(crate) fn reset(&mut self) {
        self.pending = Pending::Full;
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
            self.live.pending = Pending::Full;
            self.live.blocks = BlockIndex::default();
            self.live.geometry = Geometry::uniform(LINE_H);
            return;
        }
        let pending = std::mem::replace(&mut self.live.pending, Pending::Clean);
        let buffer = &self.buffer;
        match pending {
            Pending::Clean => return,
            Pending::One(start, removed, len) => {
                // The fast path changes no line breaks and no block kinds,
                // so the geometry still holds.
                if self.live.blocks.reparse_with(
                    |r| buffer.slice(r),
                    || buffer.text(),
                    buffer.len_bytes(),
                    start,
                    &removed,
                    len,
                ) {
                    return;
                }
            }
            Pending::Full => self.live.blocks = BlockIndex::parse(&buffer.text()),
        }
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
            if last > first && self.buffer.line_text(last).trim().starts_with(['=', '-']) {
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
                if self.live.decos.len() >= DECO_CACHE {
                    self.live.decos.clear();
                }
                // Parse from the start of the block's first line: an
                // indented code block's range begins after its indent.
                let from = self.buffer.line_start(self.buffer.line_of(r.start));
                let d = self
                    .buffer
                    .slice(from..r.end)
                    .map(|t| decorate(&t, from))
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

#[cfg(test)]
mod tests {
    use super::ViewMode;
    use crate::{Editor, LINE_H};
    use gpui_kit::{TestAppContext, WindowHandle};
    use markaround_text::Buffer;

    fn editor(cx: &mut TestAppContext, text: &str) -> WindowHandle<Editor> {
        let text = text.to_string();
        cx.add_window(move |_, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(text.as_bytes()).unwrap();
            e
        })
    }

    /// Every line's drawn size agrees with its geometry.
    fn assert_consistent(e: &mut Editor) {
        for line in 0..e.buffer.len_lines() {
            let tall = e.geometry().height(line) > LINE_H;
            let v = e.line_view(line);
            let big = crate::live::heading_scale(v.heading) > 1.0;
            assert_eq!(tall, big, "line {line}: {:?}", e.buffer.line_text(line));
        }
    }

    // Lines: 0 `# One`, 2-3 setext, 5 quoted heading, 7 indented code,
    // 9 list heading, 11 `#### Four`.
    const DOC: &str = "# One\n\nTitle\n=====\n\n> # Quoted\n\n    # indented code\n\n- ## Listed\n\n#### Four\ntext\n";

    #[gpui_kit::test]
    fn geometry_matches_line_views(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            assert_consistent(e);
            // The setext underline and nested headings are normal height.
            assert_eq!(e.geometry().height(3), LINE_H);
            assert_eq!(e.geometry().height(5), LINE_H);
            assert_eq!(e.geometry().height(7), LINE_H);
            assert_eq!(e.geometry().height(9), LINE_H);
            assert!(e.geometry().height(2) > LINE_H);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn indented_code_renders_as_code(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            let v = e.line_view(7);
            assert!(v.code_block);
            assert_eq!(v.heading, None);
            assert_eq!(v.display, "    # indented code");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn index_follows_edits_undo_and_mode_switches(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            assert_consistent(e);
            // A fast-path edit inside a heading, then one that adds a line.
            e.move_to(3, false, false);
            e.insert("x", false);
            assert_consistent(e);
            e.insert("\n\n## New\n", true);
            assert_consistent(e);
            assert!(e.geometry().height(2) > LINE_H);
            e.undo();
            assert_consistent(e);
            e.toggle_view_mode();
            assert_eq!(e.live.mode, ViewMode::Source);
            assert_eq!(e.geometry().height(0), LINE_H);
            e.insert("#", true);
            e.toggle_view_mode();
            assert_consistent(e);
        })
        .unwrap();
    }
}
