//! Syntax highlighting of fenced code blocks, in every View Mode
//! (ADR-0003: tree-sitter colours the code; pulldown-cmark found the
//! block). Highlighting must not hold up typing (PRD 3), so:
//!
//! - A block's highlights are kept by its language and code text
//!   ([`CodeHighlights::by_code`]). An edit elsewhere, or scrolling, finds
//!   them again by the same code; only the block an edit changed is
//!   highlighted again.
//! - Blocks are highlighted when a line of theirs is drawn: those in view,
//!   and the few lines around them that are measured.
//! - A small block whose grammar is built is highlighted at once; a larger
//!   one, or one whose grammar is not yet built, on a background thread,
//!   and drawn plain until it is done. A block over [`MAX_BYTES`] stays
//!   plain.
//!
//! What is drawn comes from the current text: the highlights of the code
//! as it is now, mapped to Document offsets through the block's current
//! pieces ([`markaround_highlight::to_document`]), so a stale result can
//! never colour the wrong text. Colours are looked up from the role when
//! a line is shaped, so an Appearance change needs nothing here.

use crate::Editor;
use gpui_kit::Context;
use markaround_highlight::{highlight, is_loaded, to_document, Highlight, Lang, Role};
use markaround_syntax::decorate::{CodePiece, FencedCode};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

/// Code up to this long is highlighted on the UI thread once its grammar
/// is built: about a millisecond in the shipped build (3.5-4.5 MB/s,
/// measured with markaround-highlight's speed example).
pub(crate) const SYNC_BYTES: usize = 4 * 1024;
/// Longer code is not highlighted: it would take most of a second.
pub(crate) const MAX_BYTES: usize = 512 * 1024;
/// Highlights kept for at most this many distinct blocks, and this much
/// memory (code text and highlights) in all. Blocks drawn in the last
/// [`KEEP_FRAMES`] frames are kept even past these, so blocks in view are
/// never evicted by each other and highlighted again and again.
const CACHE_BLOCKS: usize = 256;
const CACHE_BYTES: usize = 8 << 20;
/// Mapped highlights kept for at most this many blocks, and this much
/// memory in all.
const FENCE_CACHE: usize = 512;
const FENCE_BYTES: usize = 8 << 20;
/// A block counts as in view for this many frames after it was last
/// drawn: a few, for views of the Document drawn one after another.
const KEEP_FRAMES: u64 = 4;

/// Document ranges and their roles, sorted and disjoint.
pub(crate) type DocHighlights = Rc<Vec<(Range<usize>, Role)>>;

/// One block's code and its highlights.
struct Entry {
    code: String,
    spans: Vec<Highlight>,
    /// The frame it was last drawn in.
    used: u64,
}

impl Entry {
    /// The memory it holds.
    fn bytes(&self) -> usize {
        self.code.capacity() + self.spans.capacity() * std::mem::size_of::<Highlight>()
    }
}

/// One block's highlights in Document offsets.
struct Mapped {
    /// The key of the code they are for; None for code not highlighted
    /// (no known language, too long).
    key: Option<u64>,
    hl: DocHighlights,
}

fn mapped_bytes(h: &[(Range<usize>, Role)]) -> usize {
    h.len() * std::mem::size_of::<(Range<usize>, Role)>()
}

#[derive(Default)]
pub(crate) struct CodeHighlights {
    /// Highlights by a hash of language and code; the code is kept to
    /// make sure.
    by_code: HashMap<u64, Entry>,
    /// The memory `by_code` holds.
    bytes: usize,
    /// Each fenced block's highlights in Document offsets, by the block's
    /// start: dropped on every edit, and when a background result lands.
    by_fence: HashMap<usize, Mapped>,
    /// The memory `by_fence` holds.
    fence_bytes: usize,
    /// The frame being drawn, counted up as each ends
    /// ([`Editor::spawn_highlights`]).
    frame: u64,
    /// The frame each key's code was last drawn in.
    seen: HashMap<u64, u64>,
    /// Code waiting to be highlighted on a background thread.
    wanted: Vec<(u64, Lang, String)>,
    /// What is waiting or running, so it is asked for once.
    pending: HashSet<u64>,
    /// Blocks highlighted, on either thread (for tests of the cache).
    #[cfg(test)]
    pub(crate) runs: usize,
}

/// Push the highlights `h` on the line from `start` to `end` (Document
/// offsets) to `out`, in line offsets.
pub(crate) fn on_line(
    h: &[(Range<usize>, Role)],
    start: usize,
    end: usize,
    out: &mut Vec<(Range<usize>, Role)>,
) {
    let i = h.partition_point(|(r, _)| r.end <= start);
    for (r, role) in h.get(i..).unwrap_or_default() {
        if r.start >= end {
            break;
        }
        let (a, b) = (r.start.max(start), r.end.min(end));
        if a < b {
            out.push((a - start..b - start, *role));
        }
    }
}

fn key(lang: Lang, code: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (lang, code).hash(&mut h);
    h.finish()
}

impl CodeHighlights {
    /// The Document changed: what is mapped to its offsets is stale.
    pub(crate) fn edited(&mut self) {
        self.by_fence.clear();
        self.fence_bytes = 0;
    }

    /// The block starting at `at` has its highlights mapped.
    pub(crate) fn mapped(&self, at: usize) -> bool {
        self.by_fence.contains_key(&at)
    }

    /// The mapped highlights of the block starting at `at`, which is drawn.
    pub(crate) fn mapped_at(&mut self, at: usize) -> Option<DocHighlights> {
        let m = self.by_fence.get(&at)?;
        let (key, hl) = (m.key, m.hl.clone());
        if let Some(k) = key {
            self.drawn(k);
        }
        Some(hl)
    }

    fn map(&mut self, at: usize, key: Option<u64>, hl: DocHighlights) {
        let add = mapped_bytes(&hl);
        if self.by_fence.len() >= FENCE_CACHE || self.fence_bytes + add > FENCE_BYTES {
            // Mapping again is cheap: from `by_code`, without highlighting.
            self.edited();
        }
        self.fence_bytes += add;
        if let Some(old) = self.by_fence.insert(at, Mapped { key, hl }) {
            self.fence_bytes -= mapped_bytes(&old.hl);
        }
    }

    /// Drop the blocks mapped for the code with key `key`.
    fn unmap(&mut self, key: u64) {
        let mut freed = 0;
        self.by_fence.retain(|_, m| {
            let keep = m.key != Some(key);
            if !keep {
                freed += mapped_bytes(&m.hl);
            }
            keep
        });
        self.fence_bytes -= freed;
    }

    /// The code with key `key` is drawn in this frame.
    fn drawn(&mut self, key: u64) {
        self.seen.insert(key, self.frame);
        if let Some(e) = self.by_code.get_mut(&key) {
            e.used = self.frame;
        }
    }

    /// The code with key `key` was drawn in the last few frames.
    fn in_view(&self, key: u64) -> bool {
        self.seen
            .get(&key)
            .is_some_and(|&f| f + KEEP_FRAMES > self.frame)
    }

    /// A frame was drawn.
    fn end_frame(&mut self) {
        self.frame += 1;
        let frame = self.frame;
        self.seen.retain(|_, f| *f + KEEP_FRAMES > frame);
    }

    fn keep(&mut self, key: u64, code: String, spans: Vec<Highlight>) {
        self.keep_within(key, code, spans, CACHE_BLOCKS, CACHE_BYTES);
    }

    /// Keep `spans`, evicting the blocks drawn longest ago to stay within
    /// `blocks` entries and `bytes` of memory, but none still in view.
    fn keep_within(
        &mut self,
        key: u64,
        code: String,
        spans: Vec<Highlight>,
        blocks: usize,
        bytes: usize,
    ) {
        let e = Entry {
            code,
            spans,
            used: self.seen.get(&key).copied().unwrap_or(self.frame),
        };
        let add = e.bytes();
        if let Some(old) = self.by_code.remove(&key) {
            self.bytes -= old.bytes();
        }
        while self.by_code.len() >= blocks || self.bytes + add > bytes {
            let frame = self.frame;
            let oldest = self
                .by_code
                .iter()
                .filter(|(_, e)| e.used + KEEP_FRAMES <= frame)
                .min_by_key(|(_, e)| e.used)
                .map(|(k, _)| *k);
            let Some(old) = oldest.and_then(|k| self.by_code.remove(&k)) else {
                // All in view: over the budget until some is not.
                break;
            };
            self.bytes -= old.bytes();
        }
        self.bytes += add;
        self.by_code.insert(key, e);
    }

    fn cached(&mut self, key: u64, code: &str) -> Option<&[Highlight]> {
        self.drawn(key);
        self.by_code
            .get(&key)
            .filter(|e| e.code == code)
            .map(|e| e.spans.as_slice())
    }
}

/// The code's length, from the block's pieces, without reading it.
fn code_len(f: &FencedCode) -> usize {
    f.code
        .iter()
        .map(|p| match p {
            CodePiece::Slice(r) => r.len(),
            CodePiece::Spaces(n) => *n,
        })
        .sum()
}

impl Editor {
    /// The highlights of fenced block `f`, in Document offsets: empty for
    /// a block in no known language, too long, or still being highlighted.
    pub(crate) fn fence_highlights(&mut self, f: &FencedCode) -> DocHighlights {
        if let Some(h) = self.live.code.mapped_at(f.range.start) {
            return h;
        }
        let (key, h) = self.find_fence_highlights(f);
        let h = Rc::new(h);
        self.live.code.map(f.range.start, key, h.clone());
        h
    }

    /// The key of `f`'s code, if it is highlighted, and its highlights.
    fn find_fence_highlights(
        &mut self,
        f: &FencedCode,
    ) -> (Option<u64>, Vec<(Range<usize>, Role)>) {
        let Some(lang) = f.lang.as_deref().and_then(Lang::from_info) else {
            return (None, vec![]);
        };
        let len = code_len(f);
        if len == 0 || len > MAX_BYTES {
            return (None, vec![]);
        }
        let Some(code) = f.code_with(|r| self.buffer.slice(r)) else {
            return (None, vec![]);
        };
        let key = key(lang, &code);
        let c = &mut self.live.code;
        if let Some(spans) = c.cached(key, &code) {
            return (Some(key), to_document(f, &code, spans));
        }
        if code.len() <= SYNC_BYTES && is_loaded(lang) {
            let spans = highlight(lang, &code);
            #[cfg(test)]
            {
                c.runs += 1;
            }
            let doc = to_document(f, &code, &spans);
            c.keep(key, code, spans);
            return (Some(key), doc);
        }
        if c.pending.insert(key) {
            c.wanted.push((key, lang, code));
        }
        (Some(key), vec![])
    }

    /// A frame was drawn: start highlighting, on background threads, the
    /// code it asked for. Each result is kept by its code, and the Editor
    /// drawn again if the code is still in view.
    pub(crate) fn spawn_highlights(&mut self, cx: &mut Context<Self>) {
        self.live.code.end_frame();
        for (key, lang, code) in std::mem::take(&mut self.live.code.wanted) {
            let job = cx.background_executor().spawn(async move {
                let spans = highlight(lang, &code);
                (code, spans)
            });
            cx.spawn(async move |this, cx| {
                let (code, spans) = job.await;
                let _ = this.update(cx, |e, cx| {
                    let c = &mut e.live.code;
                    c.pending.remove(&key);
                    #[cfg(test)]
                    {
                        c.runs += 1;
                    }
                    c.keep(key, code, spans);
                    // Blocks mapped while it ran were mapped without it.
                    c.unmap(key);
                    if c.in_view(key) {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;
    use crate::live::ViewMode;
    use crate::preview::LineView;
    use gpui_kit::{TestAppContext, VisualTestContext, WindowHandle};
    use markaround_text::Buffer;

    fn editor(cx: &mut TestAppContext, text: &str) -> WindowHandle<Editor> {
        let text = text.to_string();
        cx.add_window(move |_, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(text.as_bytes()).unwrap();
            e.live.reset();
            e
        })
    }

    /// The text of `line` drawn with role `role`.
    fn coloured(v: &LineView, role: Role) -> Vec<String> {
        let mut at = 0;
        let mut out = vec![];
        for (len, st) in &v.runs {
            if st.syntax == Some(role) {
                out.push(v.display[at..at + len].to_string());
            }
            at += len;
        }
        out
    }

    /// Highlight every line now, as drawing would.
    fn draw_all(e: &mut Editor) -> Vec<LineView> {
        (0..e.buffer.len_lines()).map(|l| e.line_view(l)).collect()
    }

    const DOC: &str = "Intro\n\n```rust\nlet a = 1;\n```\n\nMiddle\n\n```rust\nfn b() {}\n```\n";

    /// Edits elsewhere and drawing again find a block's highlights by its
    /// code; an edit inside a block highlights that block alone again, and
    /// its colours follow the new text.
    #[gpui_kit::test]
    fn an_edit_highlights_only_its_own_block_again(cx: &mut TestAppContext) {
        // Built here, so the blocks are highlighted at once.
        highlight(Lang::Rust, "");
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            let v = draw_all(e);
            assert_eq!(coloured(&v[3], Role::Keyword), ["let"]);
            assert_eq!(coloured(&v[9], Role::Keyword), ["fn"]);
            assert_eq!(e.live.code.runs, 2);
            draw_all(e);
            assert_eq!(e.live.code.runs, 2, "drawn again: nothing highlighted");
            // Typing in the prose between them.
            e.move_to(DOC.find("Middle").unwrap(), false, false);
            e.insert("More ", false);
            let v = draw_all(e);
            assert_eq!(
                e.live.code.runs, 2,
                "an edit elsewhere: nothing highlighted"
            );
            assert_eq!(coloured(&v[9], Role::Keyword), ["fn"]);
            // Typing in the first block's code.
            e.move_to(e.buffer.text().find("let a").unwrap(), false, false);
            e.insert("const C: u8 = 2; ", false);
            let v = draw_all(e);
            assert_eq!(e.live.code.runs, 3, "the edited block alone");
            assert_eq!(coloured(&v[3], Role::Keyword), ["const", "let"]);
            assert_eq!(coloured(&v[3], Role::Type), ["u8"]);
            assert_eq!(coloured(&v[9], Role::Keyword), ["fn"]);
            // Undo brings back the first text, whose highlights are kept.
            e.undo();
            let v = draw_all(e);
            assert_eq!(e.live.code.runs, 3, "undone: highlighted before");
            assert_eq!(coloured(&v[3], Role::Keyword), ["let"]);
        })
        .unwrap();
    }

    /// Source Mode keeps no block index for a Document without fences;
    /// typing one keeps it, and the code is highlighted at once.
    #[gpui_kit::test]
    fn source_mode_highlights_a_fence_once_one_is_typed(cx: &mut TestAppContext) {
        highlight(Lang::Rust, "");
        let w = editor(cx, "Text\n");
        w.update(cx, |e, _, _| {
            e.set_view_mode(ViewMode::Source);
            e.line_view(0);
            assert!(e.live.blocks().blocks().is_empty());
            let end = e.buffer.len_bytes();
            assert!(e.replace_range(end..end, "```rust\nlet a = 1;\n```\n", true));
            assert_eq!(coloured(&e.line_view(2), Role::Keyword), ["let"]);
            assert!(coloured(&e.line_view(1), Role::Keyword).is_empty());
            // An undo is looked at afresh: no fence, no index.
            e.undo();
            e.line_view(0);
            assert!(e.live.blocks().blocks().is_empty());
        })
        .unwrap();
    }

    /// Unknown languages, no info string and indented code stay plain;
    /// so does code over the cap.
    #[gpui_kit::test]
    fn unknown_indented_and_huge_code_stay_plain(cx: &mut TestAppContext) {
        highlight(Lang::Rust, "");
        let big = "let x = 1;\n".repeat(MAX_BYTES / 11 + 1);
        let doc = format!(
            "```nonsense\nlet a = 1;\n```\n\n```\nlet b = 1;\n```\n\n    let c = 1;\n\n```rust\n{big}```\n"
        );
        let w = editor(cx, &doc);
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        for mode in [ViewMode::Live, ViewMode::Source] {
            w.update(&mut vcx, |e, _, cx| {
                e.set_view_mode(mode);
                for l in [1, 5, 8, 11, 12] {
                    let v = e.line_view(l);
                    assert!(
                        v.runs.iter().all(|r| r.1.syntax.is_none()),
                        "{mode:?} line {l}"
                    );
                }
                e.spawn_highlights(cx);
            })
            .unwrap();
            vcx.run_until_parked();
            w.update(&mut vcx, |e, _, _| assert_eq!(e.live.code.runs, 0))
                .unwrap();
        }
    }

    /// Code longer than the UI thread takes, or in a grammar not built
    /// yet, is highlighted in the background and drawn when done.
    #[gpui_kit::test]
    fn long_code_is_highlighted_in_the_background(cx: &mut TestAppContext) {
        let body = "let x = 1;\n".repeat(SYNC_BYTES / 11 + 1);
        let doc = format!(
            "> ```rs\n{}> ```\n",
            body.lines().map(|l| format!("> {l}\n")).collect::<String>()
        );
        let w = editor(cx, &doc);
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        w.update(&mut vcx, |e, _, cx| {
            assert!(coloured(&e.line_view(1), Role::Keyword).is_empty());
            e.spawn_highlights(cx);
        })
        .unwrap();
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(e.live.code.runs, 1);
            assert_eq!(coloured(&e.line_view(1), Role::Keyword), ["let"]);
            assert_eq!(coloured(&e.line_view(1), Role::Constant), ["1"]);
        })
        .unwrap();
    }

    /// A result that lands after the code changed colours nothing: it is
    /// kept for the code it was made from.
    #[gpui_kit::test]
    fn a_late_result_does_not_colour_changed_code(cx: &mut TestAppContext) {
        let body = "let x = 1;\n".repeat(SYNC_BYTES / 11 + 1);
        let doc = format!("```rust\n{body}```\n");
        let w = editor(cx, &doc);
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        w.update(&mut vcx, |e, _, cx| {
            e.line_view(1);
            e.spawn_highlights(cx);
            // Before it lands, the code changes: "let" becomes "lex".
            assert!(e.replace_range(10..11, "x", true));
        })
        .unwrap();
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| {
            let v = e.line_view(1);
            assert_eq!(v.display, "lex x = 1;");
            assert!(coloured(&v, Role::Keyword).is_empty(), "{:?}", v.runs);
        })
        .unwrap();
    }

    fn spans_of(n: usize) -> Vec<Highlight> {
        (0..n)
            .map(|i| Highlight {
                range: i..i + 1,
                role: Role::Keyword,
            })
            .collect()
    }

    /// Blocks drawn in the last few frames are never evicted, even past
    /// the budget, so blocks in view can't evict each other and be
    /// highlighted again forever; blocks drawn longest ago go first.
    #[test]
    fn the_cache_evicts_the_oldest_blocks_but_none_in_view() {
        let mut c = CodeHighlights::default();
        for k in 0..3 {
            c.drawn(k);
            c.keep_within(k, "x".into(), vec![], 2, usize::MAX);
        }
        assert_eq!(c.by_code.len(), 3, "all in view: over the budget");
        // Block 1 drawn again later than 0; then neither is in view.
        for _ in 0..2 {
            c.end_frame();
        }
        c.drawn(1);
        for _ in 0..KEEP_FRAMES {
            c.end_frame();
        }
        c.drawn(2);
        c.drawn(3);
        c.keep_within(3, "x".into(), vec![], 3, usize::MAX);
        let mut kept: Vec<u64> = c.by_code.keys().copied().collect();
        kept.sort();
        assert_eq!(kept, [1, 2, 3], "0, drawn longest ago, went first");
        for _ in 0..KEEP_FRAMES {
            c.end_frame();
        }
        c.drawn(3);
        c.drawn(4);
        c.keep_within(4, "x".into(), vec![], 2, usize::MAX);
        let mut kept: Vec<u64> = c.by_code.keys().copied().collect();
        kept.sort();
        assert_eq!(kept, [3, 4]);
    }

    /// The memory budget counts the highlights, not only the code.
    #[test]
    fn the_cache_counts_the_highlights_memory() {
        let mut c = CodeHighlights::default();
        let spans = spans_of(1000);
        let need = 1000 * std::mem::size_of::<Highlight>();
        c.keep(1, "ab".into(), spans);
        assert!(c.bytes >= need, "{} < {need}", c.bytes);
        for _ in 0..KEEP_FRAMES {
            c.end_frame();
        }
        c.keep_within(2, "ab".into(), spans_of(1000), 10, need + 100);
        assert_eq!(c.by_code.len(), 1, "the first block's highlights evicted");
        assert!(c.by_code.contains_key(&2));
    }

    /// Mapped highlights have a memory cap too.
    #[test]
    fn mapped_highlights_are_capped_by_memory() {
        let mut c = CodeHighlights::default();
        let n = FENCE_BYTES / std::mem::size_of::<(Range<usize>, Role)>() * 3 / 5;
        let big = || Rc::new(vec![(0..1, Role::Keyword); n]);
        c.map(0, Some(1), big());
        c.map(10, Some(2), big());
        assert_eq!(c.by_fence.len(), 1);
        assert!(c.fence_bytes <= FENCE_BYTES);
        c.unmap(2);
        assert_eq!((c.by_fence.len(), c.fence_bytes), (0, 0));
    }

    /// A background result for code no longer in view draws nothing
    /// (no repaint), but is kept, and shown once the block is back.
    #[gpui_kit::test]
    fn a_result_out_of_view_is_kept_and_shown_later(cx: &mut TestAppContext) {
        let body = "let x = 1;\n".repeat(SYNC_BYTES / 11 + 1);
        let doc = format!("```rust\n{body}```\n");
        let w = editor(cx, &doc);
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        w.update(&mut vcx, |e, _, cx| {
            assert!(coloured(&e.line_view(1), Role::Keyword).is_empty());
            e.spawn_highlights(cx);
            // Scrolled away: frames drawn without the block.
            for _ in 0..KEEP_FRAMES {
                e.spawn_highlights(cx);
            }
        })
        .unwrap();
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| {
            assert!(!e
                .live
                .code
                .in_view(*e.live.code.by_code.keys().next().unwrap()));
            assert_eq!(e.live.code.runs, 1);
            assert_eq!(coloured(&e.line_view(1), Role::Keyword), ["let"]);
        })
        .unwrap();
    }
}
