//! Code blocks on the canvas: their background and badge, the buttons
//! that copy a fenced block's code or open a Diagram's menu, and scrolling
//! a block sideways.
//!
//! In Live Preview and Reading Mode code doesn't wrap: a block with a line
//! wider than the text column scrolls sideways as a whole, as a wide table
//! does (`sideways.rs`), unless the view is asked to wrap it (its Wrap
//! button, Wrap Code Block). A wrapped line's later rows start under its
//! indentation. How wide its widest line is comes from shaping the
//! few lines with the most bytes, once per edit, and the lines in view:
//! never every line of a long block.

use super::*;

/// A fenced code block as painted (Live Preview, Reading Mode), in window
/// coordinates: while the pointer is over it, its copy button shows at the
/// right of its header row. Kept for hit-testing.
pub(crate) struct CodeBox {
    /// The block, fences included, in document offsets.
    pub block: Range<usize>,
    pub left: Pixels,
    pub right: Pixels,
    pub top: Pixels,
    pub bottom: Pixels,
    /// The copy button, when the header row is painted and the pane is
    /// wide enough for it. Laid out whether shown or not, so a click that
    /// beats the hover repaint still lands.
    pub button: Option<Bounds<Pixels>>,
    /// The button right of it that opens a Diagram's menu, when the block
    /// is one and its picture shows.
    pub menu: Option<Bounds<Pixels>>,
    /// The button left of the copy button that opens the Diagram in a
    /// dialog, when its menu shows and the pane has room.
    pub open: Option<Bounds<Pixels>>,
    /// The button left of those that wraps or unwraps the block,
    /// when a line is too wide or it is wrapped, and the pane has room.
    pub wrap: Option<Bounds<Pixels>>,
    /// The view wraps it.
    pub(super) wraps: bool,
}

/// What of a fenced code block is under the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodeHit {
    Block,
    Copy,
    /// The button that opens a Diagram's menu.
    Menu,
    /// The button that opens a Diagram in a dialog.
    Open,
    /// The button that wraps or unwraps the block.
    Wrap,
}

impl CodeBox {
    pub(super) fn contains(&self, p: Point<Pixels>) -> bool {
        self.left <= p.x && p.x < self.right && self.top <= p.y && p.y < self.bottom
    }
}

/// The copy button's height, and its padding either side of its label.
const COPY_H: f32 = 18.0;
pub(super) const COPY_PAD: f32 = 6.0;
/// The width of the button that opens a Diagram's menu, and its gap.
const MENU_W: f32 = 20.0;
const MENU_GAP: f32 = 4.0;
/// The labels of the button that wraps a block, and that unwraps it.
const WRAP: &str = "Wrap";
const UNWRAP: &str = "Unwrap";
/// The label of the button that opens a Diagram.
const OPEN: &str = "Open";
/// Space between Front Matter's fence, which shows, and its badge.
const BADGE_GAP: f32 = 8.0;

/// How many of a code block's longest lines, by bytes, are shaped to find
/// how wide it is.
const LONGEST: usize = 4;
/// How many code blocks' widths a view keeps, at most.
const MAX_WIDTHS: usize = 64;

/// A code block drawn this frame that scrolls sideways, in window
/// coordinates: what shows of it, and how far it is scrolled and can be.
pub(super) struct CodeSide {
    pub(super) key: BlockKey,
    /// Its background's left edge, where scrolled text is cut off, and the
    /// column's right edge.
    pub(super) left: Pixels,
    pub(super) right: Pixels,
    pub(super) top: Pixels,
    pub(super) bottom: Pixels,
    pub(super) scroll_x: Pixels,
    pub(super) max_x: Pixels,
}

/// How far left of its text a block that scrolls sideways starts: a code
/// block's background; a table shown raw has none.
fn side_inset(key: BlockKey) -> Pixels {
    match key.0 {
        Sideways::Code => px(CODE_INSET),
        _ => px(0.),
    }
}

/// A line of a fenced code block, as drawn. A Diagram's picture is part of
/// its row.
pub(super) struct CodeRow {
    block: Range<usize>,
    header: bool,
    left: Pixels,
    top: Pixels,
    bottom: Pixels,
}

impl Drawing {
    /// If `l` is code, its background, `h` tall, and its badge.
    pub(super) fn code_row(&mut self, s: &FrameView, l: &TextLine, h: Pixels, window: &Window) {
        let left = l.origin.x - px(CODE_INSET);
        let (top, bottom) = (l.origin.y, l.origin.y + h);
        if l.view.code_block && s.col_right > left {
            self.layers.quads.push(fill(
                Bounds::from_corners(point(left, top), point(s.col_right, bottom)),
                pal().code_block_bg,
            ));
        }
        let Some(f) = &l.view.fence else { return };
        self.code_rows.push(CodeRow {
            block: f.block.clone(),
            header: f.header,
            left,
            top,
            bottom,
        });
        // The badge, where the hidden fence was, or after Front Matter's
        // fence, which shows.
        if let Some(badge) = &f.badge {
            let shaped = shape_small(badge, pal().muted, window);
            // Where it is unscrolled: it stays put while the code scrolls.
            let mut p = l.line_end();
            p.x += l.shift;
            if !l.view.display.is_empty() {
                p.x += px(BADGE_GAP);
            }
            let cut = Some((s.bounds.left(), s.col_right));
            self.layers.lines.push((p, l.row_h, shaped, cut));
        }
    }

    /// If `line`, shaped `width` wide with its text at `origin` and `h`
    /// tall, is in a code block that scrolls sideways: that block.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn code_side(
        &mut self,
        e: &mut Editor,
        s: &FrameView,
        line: usize,
        view: &LineView,
        width: Pixels,
        origin: Point<Pixels>,
        h: Pixels,
        window: &Window,
    ) -> Option<&CodeSide> {
        // A Diagram's source, while its picture shows in its place, is not
        // drawn.
        if s.looks.iter().any(|d| d.hidden && d.lines.contains(&line)) {
            return None;
        }
        let (key, lines) = e.side_block_of(line, view)?;
        // In a pane too narrow for its text, or quoted too deep, nothing
        // of it shows to scroll.
        let shows = s.col_right - origin.x;
        if shows <= px(0.) {
            return None;
        }
        let bottom = origin.y + h;
        match self.code_sides.iter().position(|c| c.key == key) {
            Some(i) => self.code_sides[i].bottom = bottom,
            None => {
                let seen = self.code_seen.get(&key).copied().unwrap_or_default();
                let (scroll_x, max_x) = e.code_scroll(key, lines, seen.max(width), shows, window);
                self.code_sides.push(CodeSide {
                    key,
                    left: origin.x - side_inset(key),
                    right: s.col_right,
                    top: origin.y,
                    bottom,
                    scroll_x,
                    max_x,
                });
            }
        }
        self.code_sides.iter().find(|c| c.key == key)
    }

    /// The scrollbars of the code blocks drawn that scroll sideways: inside
    /// each block's last row, or at the bottom of the view while its end is
    /// below. `view` is the one drawn.
    pub(super) fn code_bars(&mut self, e: &Editor, s: &FrameView, view: crate::views::ViewId) {
        for c in self.code_sides.iter().filter(|c| c.max_x > px(0.)) {
            // Inside a code block's last row, its fence or padding; under a
            // raw table, as under its grid, not over its last row's text.
            let y = match c.key.0 {
                Sideways::Code => c.bottom.min(s.bounds.bottom()) - px(SIDE_BAR_HIT),
                _ => c.bottom.min(s.bounds.bottom() - px(SIDE_BAR_HIT)),
            }
            .max(c.top);
            let bar = side_bar(c.left, c.right, y, c.scroll_x, c.max_x);
            self.layers
                .over
                .push(side_thumb(&bar, e.side_bar_hot(view, c.key)));
            self.wides.push(Wide {
                key: c.key,
                left: c.left,
                right: c.right,
                top: c.top,
                bottom: c.bottom,
                max_x: c.max_x,
                bar,
            });
        }
    }

    /// Each fenced block's box, and its copy button while the pointer is
    /// over it or its code was just copied.
    pub(super) fn code_boxes(
        &mut self,
        e: &Editor,
        s: &FrameView,
        window: &Window,
    ) -> Vec<CodeBox> {
        let mut boxes: Vec<CodeBox> = vec![];
        if self.code_rows.is_empty() {
            return boxes;
        }
        // The buttons fit their wider labels.
        let width = |label: &str| shape_small(label, pal().muted, window).width + px(2. * COPY_PAD);
        let (copy_w, wrap_w, open_w) = (width("Copied"), width(UNWRAP), width(OPEN));
        for r in self.code_rows.drain(..) {
            match boxes.last_mut() {
                Some(b) if b.block == r.block => b.bottom = r.bottom,
                _ => boxes.push(CodeBox {
                    block: r.block,
                    left: r.left,
                    right: s.col_right,
                    top: r.top,
                    bottom: r.bottom,
                    button: None,
                    menu: None,
                    open: None,
                    wrap: None,
                    wraps: false,
                }),
            }
            if let Some(b) = boxes.last_mut().filter(|_| r.header) {
                let line = e.buffer.line_of(b.block.start);
                let drawn = s.looks.iter().any(|l| l.current && l.lines.contains(&line));
                let key = e.buffer.line_start(line);
                // Offered while a line is too wide to show, or it wraps;
                // not over a Diagram's picture, which hides its code.
                let hidden = s.looks.iter().any(|l| l.hidden && l.lines.contains(&line));
                b.wraps = !hidden && e.view.side_scrolls.wrapped.contains(&key);
                let wide = self
                    .code_sides
                    .iter()
                    .any(|c| c.key == (Sideways::Code, key) && c.max_x > px(0.));
                let wrap_w = (!hidden && (wide || b.wraps)).then_some(wrap_w);
                b.place_buttons(r.top, r.bottom, copy_w, wrap_w, drawn.then_some(open_w));
            }
        }
        for b in &boxes {
            self.code_buttons(e, b, window);
        }
        boxes
    }

    /// Draw the buttons of `b`, if they show.
    fn code_buttons(&mut self, e: &Editor, b: &CodeBox, window: &Window) {
        let Some(copy) = b.button else { return };
        let copied = e.code_copied.as_ref().is_some_and(|c| c.0 == b.block.start);
        let hover = e.view.code_hover.filter(|h| h.0 == b.block.start);
        if hover.is_none() && !copied {
            return;
        }
        let label = if copied { "Copied" } else { "Copy" };
        let menu = b.menu.map(|m| (m, CodeHit::Menu, "\u{25BE}"));
        let open = b.open.map(|o| (o, CodeHit::Open, OPEN));
        let wrap = b
            .wrap
            .map(|w| (w, CodeHit::Wrap, if b.wraps { UNWRAP } else { WRAP }));
        let buttons = [(copy, CodeHit::Copy, label)]
            .into_iter()
            .chain(menu)
            .chain(open)
            .chain(wrap);
        for (r, hit, label) in buttons {
            let hot = hover.is_some_and(|h| h.1 == hit);
            let ink = if hot { pal().text } else { pal().muted };
            let shaped = shape_small(label, ink, window);
            let x = r.left() + (r.size.width - shaped.width) / 2.;
            let bg = if hot {
                pal().surface_hover
            } else {
                pal().surface
            };
            self.layers.buttons.push((
                quad(r, px(4.), bg, px(1.), pal().border, BorderStyle::Solid),
                (point(x, r.top()), r.size.height, shaped, None),
            ));
        }
    }
}

impl Editor {
    /// The code block `line` is in, `view` being its view, if its lines
    /// don't wrap (Live Preview, Reading Mode) and are drawn (not a
    /// Diagram's source hidden under its picture): its key and its lines.
    /// An indented code block nested in a list or quote, which the index
    /// of top-level blocks does not hold, scrolls a line at a time.
    pub(super) fn code_block_of(
        &self,
        line: usize,
        view: &LineView,
    ) -> Option<(BlockKey, Range<usize>)> {
        if !view.code_block || view.table.is_some() || !self.view.mode.rendered() {
            return None;
        }
        let lines = match &view.fence {
            Some(f) => {
                let last = f.block.end.saturating_sub(1).max(f.block.start);
                self.buffer.line_of(f.block.start)..self.buffer.line_of(last) + 1
            }
            None => {
                let code = &self.live.code_lines;
                let i = code.partition_point(|r| r.end <= line);
                code.get(i)
                    .filter(|r| r.contains(&line))
                    .cloned()
                    .unwrap_or(line..line + 1)
            }
        };
        // A Diagram's picture hides the lines after its header row.
        if self.hides_source(lines.start) {
            return None;
        }
        Some(((Sideways::Code, self.buffer.line_start(lines.start)), lines))
    }

    /// How far code block `key`, on `lines`, is scrolled sideways, and can
    /// be, showing `shows` of its width; `seen` is the widest of its lines
    /// measured this frame.
    pub(super) fn code_scroll(
        &mut self,
        key: BlockKey,
        lines: Range<usize>,
        seen: Pixels,
        shows: Pixels,
        window: &Window,
    ) -> (Pixels, Pixels) {
        let widest = self.code_width(key, lines, window).max(seen);
        // Room past the widest line's end, as before its start.
        let max = (widest + side_inset(key) - shows).max(px(0.));
        if max <= px(0.) {
            return (px(0.), px(0.));
        }
        (self.scrolled_to(key).min(max), max)
    }

    /// How wide the longest of `lines` (by bytes) are drawn. In a
    /// monospace font a line's width grows with its bytes, but for tabs and
    /// wide or multi-byte characters; a wider line missed here counts once
    /// it is in view (`code_seen`). Shaped once for each text revision and
    /// way the block is drawn: its fences and quote markers show while the
    /// caret or selection is in it, in Live Preview.
    fn code_width(&mut self, key: BlockKey, lines: Range<usize>, window: &Window) -> Pixels {
        let start = self.buffer.line_start(lines.start);
        let end = self.buffer.line_end(lines.end - 1);
        let sel = self.sel();
        let revealed = self.view.mode == crate::live::ViewMode::Live
            && ((start <= self.view.caret && self.view.caret <= end)
                || (sel.start <= end && sel.end >= start));
        // A raw table reveals its syntax where the caret and selection are,
        // not all at once as a code block's fences.
        let within = |o: usize| o.clamp(start, end);
        let marks = (key.0 == Sideways::Table && revealed)
            .then(|| (within(self.view.caret), within(sel.start), within(sel.end)));
        let now = (self.buffer.revision(), self.view.mode, revealed, marks);
        let kept = &self.view.code_widths;
        if let Some(w) = kept.iter().find(|k| k.0 == now && k.1 == lines) {
            return w.2;
        }
        let lens = self.live.lens.get(&self.buffer);
        let mut longest: Vec<(u32, usize)> = Vec::with_capacity(LONGEST + 1);
        for line in lines.clone() {
            let len = lens.get(line).copied().unwrap_or(0);
            if longest.len() < LONGEST || longest.last().is_some_and(|l| len > l.0) {
                let at = longest.partition_point(|l| l.0 >= len);
                longest.insert(at, (len, line));
                longest.truncate(LONGEST);
            }
        }
        let mut widest = px(0.);
        for (_, line) in longest {
            let view = self.line_view(line);
            widest = widest.max(self.rows_for(line, &view, window).width());
        }
        let kept = &mut self.view.code_widths;
        // Kept for the text as it is, and never many: scrolling a long
        // Document past its code blocks keeps one each.
        kept.retain(|k| k.0 .0 == now.0);
        if kept.len() >= MAX_WIDTHS {
            kept.clear();
        }
        kept.push((now, lines, widest));
        widest
    }

    /// The block of lines that don't wrap `line` is in, `view` being its
    /// view: a code block, as `code_block_of`, or a table shown as raw text
    /// (while a selection reaches across its cells), which scrolls as its
    /// grid does, under the same key.
    pub(super) fn side_block_of(
        &mut self,
        line: usize,
        view: &LineView,
    ) -> Option<(BlockKey, Range<usize>)> {
        if let Some(block) = self.code_block_of(line, view) {
            return Some(block);
        }
        if view.table.is_some() || view.code_block {
            return None;
        }
        let lines = self.table_lines_of(line)?;
        Some((
            (Sideways::Table, self.buffer.line_start(lines.start)),
            lines,
        ))
    }

    /// The block `line` is in, as `side_block_of`, if it scrolls sideways:
    /// the view does not wrap it.
    fn code_scroller(&mut self, line: usize, view: &LineView) -> Option<(BlockKey, Range<usize>)> {
        let (key, lines) = self.side_block_of(line, view)?;
        self.carry_side_scrolls();
        let wrapped = key.0 == Sideways::Code && self.view.side_scrolls.wrapped.contains(&key.1);
        (!wrapped).then_some((key, lines))
    }

    /// The view wraps the code block `line`, whose view is `view`, is in.
    pub(crate) fn code_wraps(&mut self, line: usize, view: &LineView) -> bool {
        view.code_block
            && self.code_block_of(line, view).is_some()
            && self.code_scroller(line, view).is_none()
    }

    /// Wrap the code block holding byte `at` in this view, or unwrap it
    /// if it is wrapped. False, doing nothing, outside a code block or in
    /// Source Mode, which wraps all code.
    pub(crate) fn toggle_code_wrap(&mut self, at: usize) -> bool {
        let at = at.min(self.buffer.len_bytes());
        let line = self.buffer.line_of(at);
        let view = self.line_view(line);
        let Some((key, _)) = self.code_block_of(line, &view) else {
            return false;
        };
        self.carry_side_scrolls();
        let s = &mut self.view.side_scrolls;
        let said = match s.wrapped.iter().position(|&w| w == key.1) {
            Some(i) => {
                s.wrapped.remove(i);
                "Code block unwrapped"
            }
            None => {
                s.wrapped.push(key.1);
                s.at.retain(|a| a.0 != key);
                "Code block wrapped"
            }
        };
        // Its lines are measured again; those out of view, estimated again
        // (a block nested in a list or quote is not in the geometry's key).
        self.view.layout = None;
        self.view.ime_line = None;
        self.view.geometry_key = None;
        self.view.a11y_notice = Some((self.view.caret, said.to_string()));
        true
    }

    /// The caret is in a code block Wrap Code Block acts on.
    pub(crate) fn caret_in_wrappable_code(&mut self) -> bool {
        let line = self.buffer.line_of(self.view.caret);
        let view = self.line_view(line);
        self.code_block_of(line, &view).is_some()
    }

    /// The lines of the top-level code blocks the view wraps, in order:
    /// found from the few it wraps, as this is asked every frame.
    pub(crate) fn wrapped_code_lines(&mut self) -> Vec<Range<usize>> {
        self.carry_side_scrolls();
        let code = &self.live.code_lines;
        let mut out: Vec<Range<usize>> = self
            .view
            .side_scrolls
            .wrapped
            .iter()
            .filter(|&&at| at <= self.buffer.len_bytes())
            .filter_map(|&at| {
                let line = self.buffer.line_of(at);
                let r = code.get(code.partition_point(|r| r.start < line))?;
                (r.start == line && self.buffer.line_start(line) == at).then(|| r.clone())
            })
            .collect();
        out.sort_by_key(|r| r.start);
        out.dedup();
        out
    }

    /// The widest line measured in `frame` of each code block that scrolls
    /// sideways.
    pub(super) fn code_seen(&mut self, frame: &Frame) -> HashMap<BlockKey, Pixels> {
        let mut seen: HashMap<BlockKey, Pixels> = HashMap::new();
        for (&line, (view, rows, _)) in frame {
            if let Some((key, _)) = self.code_scroller(line, view) {
                let w = seen.entry(key).or_default();
                *w = (*w).max(rows.width());
            }
        }
        seen
    }

    /// Scroll the caret's code block sideways, if it is wide, to bring the
    /// caret on `line`, as measured in `frame`, into view. True if it
    /// scrolled.
    pub(super) fn follow_caret_in_code(
        &mut self,
        line: usize,
        frame: &Frame,
        window: &Window,
    ) -> bool {
        let Some((view, rows, _)) = frame.get(&line) else {
            return false;
        };
        let Some((key, lines)) = self.code_scroller(line, view) else {
            return false;
        };
        let col = self.view.caret.saturating_sub(self.buffer.line_start(line));
        let (_, x) = rows.position(view.disp_of(col));
        let shows = px(self.view.column.width) - indent(view, window);
        if shows <= px(0.) {
            return false;
        }
        let (was, max) = self.code_scroll(key, lines, rows.width(), shows, window);
        if max <= px(0.) {
            return false;
        }
        let to = follow(x, shows, was, max);
        if to == was {
            return false;
        }
        self.scroll_side_to(key, to);
        true
    }

    /// How far `line`, whose view is `view` and rows `width` wide, is
    /// scrolled sideways now: as far as it was scrolled, but no further
    /// than its block now goes, which an edit or a wider window may have
    /// changed since it was painted.
    pub(super) fn side_scroll(
        &mut self,
        line: usize,
        view: &LineView,
        width: Pixels,
        window: &Window,
    ) -> Pixels {
        let Some((key, lines)) = self.code_scroller(line, view) else {
            return px(0.);
        };
        let shows = px(self.view.column.width) - indent(view, window);
        if shows <= px(0.) {
            return px(0.);
        }
        let (at, max) = self.code_scroll(key, lines, width, shows, window);
        // A wider line measured when painted, which this one may not be.
        let painted = self.view.layout.as_ref().and_then(|l| {
            let w = l.wides.iter().find(|w| w.key == key)?;
            Some(w.max_x)
        });
        match painted {
            Some(p) if p > max => self.scrolled_to(key).min(p),
            _ => at,
        }
    }
}

impl CodeBox {
    /// Place the buttons in the header row, `top` to `bottom`: one to copy,
    /// `copy_w` wide; if the block is a Diagram that is drawn, its menu's
    /// and, `open_w` wide, one to open it; and, `wrap_w` wide if offered,
    /// one to wrap it, the first left out of a narrow pane, then the one to
    /// open it.
    pub(super) fn place_buttons(
        &mut self,
        top: Pixels,
        bottom: Pixels,
        copy_w: Pixels,
        wrap_w: Option<Pixels>,
        open_w: Option<Pixels>,
    ) {
        let row = (bottom - top).min(px(LINE_H));
        let y = top + (row - px(COPY_H)) / 2.;
        let mut right = self.right - px(COPY_PAD);
        if open_w.is_some() && right - px(MENU_W + MENU_GAP) - copy_w >= self.left {
            let at = point(right - px(MENU_W), y);
            self.menu = Some(Bounds::new(at, size(px(MENU_W), px(COPY_H))));
            right -= px(MENU_W + MENU_GAP);
        }
        let x = right - copy_w;
        // In a pane too narrow for it, no button: one sticking out of the
        // block would be cut off.
        self.button = (x >= self.left).then(|| Bounds::new(point(x, y), size(copy_w, px(COPY_H))));
        let mut x = x;
        let mut before = |w: Option<Pixels>, wanted: bool| {
            let at = x - px(MENU_GAP) - w.filter(|_| wanted)?;
            (at >= self.left).then(|| {
                let b = Bounds::from_corners(point(at, y), point(x - px(MENU_GAP), y + px(COPY_H)));
                x = at;
                b
            })
        };
        self.open = before(open_w, self.menu.is_some());
        self.wrap = before(wrap_w, self.button.is_some());
    }
}
