//! Live Preview state: the View Mode, the block index kept current as the
//! text changes (ADR-0003), decorations per visible block, and the line
//! geometry that headings make uneven.

use crate::geometry::Geometry;
use crate::preview::{Cursor, LineView};
use crate::{Editor, LINE_H};
use gpui_kit::{Context, Window};
use markaround_syntax::decorate::{decorate, Decorations};
use markaround_syntax::{BlockIndex, BlockKind};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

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

/// Where following a link leads.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LinkTarget {
    /// An http(s) URL, for the OS opener.
    Web(String),
    /// A Markdown file, to open as a tab.
    File(PathBuf),
    /// Not followed; why, for the status line.
    Unsupported(String),
}

/// Resolve a link destination found in the Document at `doc`.
pub(crate) fn link_target(dest: &str, doc: Option<&Path>) -> LinkTarget {
    let dest = dest.trim();
    if let Some((scheme, rest)) = dest.split_once(':') {
        let is_scheme = scheme.len() > 1
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if is_scheme {
            let web = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
            return if web && rest.starts_with("//") {
                LinkTarget::Web(dest.to_string())
            } else {
                LinkTarget::Unsupported(format!("Only web and .md links can be followed: {dest}"))
            };
        }
    }
    let path = dest.split(['#', '?']).next().unwrap_or("");
    let path = percent_decode(path);
    let lower = path.to_ascii_lowercase();
    if !(lower.ends_with(".md") || lower.ends_with(".markdown")) {
        return LinkTarget::Unsupported(format!("Only web and .md links can be followed: {dest}"));
    }
    // Not absolute, nor drive-relative (`C:x.md` on Windows), so the link
    // resolves against the Document's folder.
    let rooted = Path::new(&path)
        .components()
        .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir));
    if path.starts_with(['/', '\\']) || rooted || path.contains(':') {
        return LinkTarget::Unsupported(format!("Only relative .md links can be followed: {dest}"));
    }
    let Some(dir) = doc.and_then(Path::parent) else {
        return LinkTarget::Unsupported("Save the Document to follow relative links.".into());
    };
    LinkTarget::File(dir.join(path))
}

/// Decode `%XX` escapes (a link to `my%20notes.md`). Text that does not
/// decode to UTF-8 is kept as written.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |j: usize| b.get(j).and_then(|c| (*c as char).to_digit(16));
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, _, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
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
        self.decorate_blocks(&ranges);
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

    /// Fill the decoration cache for the blocks at `ranges`.
    fn decorate_blocks(&mut self, ranges: &[Range<usize>]) {
        // Make room first, so nothing this call adds is evicted.
        if self.live.decos.len() + ranges.len() > DECO_CACHE {
            self.live.decos.clear();
        }
        for r in ranges {
            if !self.live.decos.contains_key(&r.start) {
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
    }

    /// Where the link at `offset` points, in Live Preview.
    pub(crate) fn link_at(&mut self, offset: usize) -> Option<String> {
        if self.live.mode != ViewMode::Live {
            return None;
        }
        self.refresh_live();
        let block = self.live.blocks.block_at(offset)?.range.clone();
        self.decorate_blocks(std::slice::from_ref(&block));
        self.live
            .decos
            .get(&block.start)?
            .links
            .iter()
            .find(|l| l.range.start <= offset && offset < l.range.end)
            .map(|l| l.dest.clone())
    }

    /// Toggle the task checkbox whose `[ ]` or `[x]` is at `r`. Only the
    /// one character between the brackets changes, as its own undo step,
    /// and the caret stays where it is. Refuses a range that no longer
    /// holds a checkbox.
    pub(crate) fn toggle_task(&mut self, r: Range<usize>) -> bool {
        // pulldown-cmark also takes a tab as an unchecked box.
        let new = match self.buffer.slice(r.clone()).as_deref() {
            Some("[ ]" | "[\t]") => "x",
            Some("[x]" | "[X]") => " ",
            _ => return false,
        };
        self.end_composition();
        let (caret, anchor) = (self.caret, self.anchor);
        let at = r.start + 1;
        if !self.replace_range(at..at + 1, new, true) {
            return false;
        }
        self.buffer.commit_group();
        // One byte for one byte: no offset moves.
        self.caret = caret;
        self.anchor = anchor;
        self.follow_caret = false;
        true
    }

    /// Follow a link the user Cmd/Ctrl+Clicked: web links open in the
    /// browser, relative `.md` links as a tab in this window.
    pub(crate) fn follow_link(&mut self, dest: &str, window: &mut Window, cx: &mut Context<Self>) {
        match link_target(dest, self.path.as_deref()) {
            LinkTarget::Web(url) => cx.open_url(&url),
            LinkTarget::File(path) if path.is_file() => {
                let handle = window.window_handle();
                // The Workspace can't be updated from inside this Editor's update.
                cx.defer(move |cx| crate::workspace::open_in_window(handle, path, cx));
            }
            LinkTarget::File(path) => {
                self.status = Some(format!("Link target not found: {}", path.display()));
            }
            LinkTarget::Unsupported(why) => self.status = Some(why),
        }
    }

    /// The block index, current with the buffer; `None` in Source Mode,
    /// which keeps none.
    pub(crate) fn block_index(&mut self) -> Option<&BlockIndex> {
        if self.live.mode == ViewMode::Source {
            return None;
        }
        self.refresh_live();
        Some(&self.live.blocks)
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

    /// The `[ ]` / `[x]` of the task on line `n`, as `toggle_task` takes it.
    fn task_range(e: &mut Editor, n: usize) -> std::ops::Range<usize> {
        let caret = e.buffer.len_bytes();
        e.move_to(caret, false, false);
        let v = e.line_view(n);
        let start = e.buffer.line_start(n);
        let t = v.tasks.first().expect("a task checkbox");
        start + t.buf.start..start + t.buf.end
    }

    #[gpui_kit::test]
    fn toggling_a_task_changes_one_byte_as_one_undo_step(cx: &mut TestAppContext) {
        // CRLF, a BOM, odd spacing and non-ASCII text all survive.
        let bytes = "\u{feff}- [ ]  todo é\r\n-   [X] done\r\n\r\nend  \r\n".as_bytes();
        let w = cx.add_window(move |_, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(bytes).unwrap();
            e
        });
        w.update(cx, |e, _, _| {
            let r = task_range(e, 0);
            let caret = e.caret;
            assert!(e.toggle_task(r.clone()));
            assert_eq!(e.caret, caret, "the caret stays put");
            assert!(e.buffer.is_dirty());
            let saved = e.buffer.save_bytes();
            let want = "\u{feff}- [x]  todo é\r\n-   [X] done\r\n\r\nend  \r\n";
            assert_eq!(saved, want.as_bytes());
            // Untouched Text: every other byte is the same.
            let diff = saved.iter().zip(bytes).filter(|(a, b)| a != b).count();
            assert_eq!((diff, saved.len()), (1, bytes.len()));
            // And back, on the upper-case one.
            let r2 = task_range(e, 1);
            assert!(e.toggle_task(r2));
            assert!(e.buffer.save_bytes().windows(3).any(|w| w == b"[ ]"));
            // Each toggle is its own undo step; undoing both restores the file.
            e.undo();
            assert_eq!(e.buffer.save_bytes(), want.as_bytes());
            e.undo();
            assert_eq!(e.buffer.save_bytes(), bytes);
            assert!(!e.buffer.is_dirty());
            // A range that no longer holds a checkbox is refused.
            assert!(!e.toggle_task(r.start + 1..r.end + 1));
            assert!(!e.toggle_task(r.start..r.end + 99));
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
        // A tab in the box is unchecked too, and the box is `[\t]` alone.
        let w = editor(cx, "-   \t[\t] tab\n\nend\n");
        w.update(cx, |e, _, _| {
            let r = task_range(e, 0);
            assert_eq!(e.buffer.slice(r.clone()).as_deref(), Some("[\t]"));
            assert!(e.toggle_task(r));
            assert_eq!(e.buffer.text(), "-   \t[x] tab\n\nend\n");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn links_are_found_only_in_live_preview(cx: &mut TestAppContext) {
        let w = editor(cx, "see [x](https://e.com/a) now\n");
        w.update(cx, |e, _, _| {
            assert_eq!(e.link_at(6).as_deref(), Some("https://e.com/a"));
            assert_eq!(e.link_at(1), None);
            e.toggle_view_mode();
            assert_eq!(e.link_at(6), None);
        })
        .unwrap();
    }

    #[test]
    fn link_targets() {
        use super::{link_target, LinkTarget};
        use std::path::Path;
        let doc = Path::new("/notes/a.md");
        let web = |s: &str| LinkTarget::Web(s.into());
        assert_eq!(
            link_target("https://e.com", Some(doc)),
            web("https://e.com")
        );
        assert_eq!(link_target(" HTTP://e.com ", None), web("HTTP://e.com"));
        assert_eq!(
            link_target("sub/my%20b.md#top", Some(doc)),
            LinkTarget::File("/notes/sub/my b.md".into())
        );
        assert_eq!(
            link_target("../c.MARKDOWN?x", Some(doc)),
            LinkTarget::File("/notes/../c.MARKDOWN".into())
        );
        for bad in [
            "mailto:a@b.c",
            "file:///etc/x.md",
            "javascript:x",
            "/abs.md",
            "img.png",
            "#h",
            "http:x.md",
            "C:x.md",
            "C:\\x.md",
        ] {
            assert!(
                matches!(link_target(bad, Some(doc)), LinkTarget::Unsupported(_)),
                "{bad}"
            );
        }
        // An unsaved Document has no folder to resolve against.
        assert!(matches!(
            link_target("b.md", None),
            LinkTarget::Unsupported(_)
        ));
        // Bad escapes are kept as written.
        assert_eq!(
            link_target("%zz%e9.md", Some(doc)),
            LinkTarget::File("/notes/%zz%e9.md".into())
        );
    }
}
