//! A frame of the canvas: what it is drawn from (`FrameView`), and the
//! drawing, line by line (`Drawing`). Text lines are drawn in `text.rs`, grid
//! tables in `grid.rs`, fenced code blocks' boxes and buttons in `code.rs`.

use super::*;

/// How strong an Agent Edit's tint is when new.
const AGENT_TINT_ALPHA: f32 = 0.35;

/// What is painted, each kind in order (`EditorCanvas::paint` says which
/// goes over which).
#[derive(Default)]
pub(super) struct Layers {
    pub(super) lines: Vec<TextRow>,
    /// Row backgrounds (table stripes), under inline code backgrounds.
    pub(super) under: Vec<PaintQuad>,
    pub(super) quads: Vec<PaintQuad>,
    /// Over the text: fades where lines that don't wrap are cut off.
    pub(super) over: Vec<PaintQuad>,
    /// Code blocks' copy buttons, over the fades: a box and its label.
    pub(super) buttons: Vec<(PaintQuad, TextRow)>,
    /// Check marks in ticked task checkboxes, drawn over the text.
    pub(super) checks: Vec<Path>,
    pub(super) caret: Option<PaintQuad>,
    /// Where dragged image files would go (`attach.rs`), drawn like the
    /// caret but in its own colour, focused or not.
    pub(super) drop_caret: Option<PaintQuad>,
    /// Focus mode's veils over the lines outside the caret's block.
    pub(super) dim: Vec<Bounds<Pixels>>,
    /// Block images' pixels, drawn over the quads, and the sides a picture
    /// scrolled sideways is cut off at.
    pub(super) images: Vec<PlacedImage>,
}

/// Pixels to draw, where, and the sides they are cut off at, if any.
pub(super) type PlacedImage = (
    Bounds<Pixels>,
    std::sync::Arc<RenderImage>,
    Option<(Pixels, Pixels)>,
);

/// What a frame is drawn from, the same for all its lines: the view as it is.
pub(super) struct FrameView {
    pub(super) bounds: Bounds<Pixels>,
    /// Where the text column starts and ends.
    pub(super) text_left: Pixels,
    pub(super) col_right: Pixels,
    /// Where lines that don't wrap (other than code) are cut off: short of
    /// the scrollbar.
    pub(super) cut_right: Pixels,
    scroll_y: Pixels,
    pub(super) geometry: Rc<Geometry>,
    /// The lines in view.
    lines: Range<usize>,
    /// Reading Mode has no caret to type at, nor table chrome.
    pub(super) reading: bool,
    pub(super) show_caret: bool,
    pub(super) sel: Range<usize>,
    /// The IME composition.
    pub(super) marked: Option<Range<usize>>,
    /// The line and column of the caret's cell, when it is in a table drawn
    /// as a grid.
    pub(super) cell_cursor: Option<(usize, usize)>,
    pub(super) cell_sel: Option<crate::structure::CellSel>,
    pub(super) drop_hint: Option<usize>,
    /// Find Bar matches (`find.rs`), the current one strongly. They never
    /// fade, so they ask for no frames.
    pub(super) finds: Vec<(Range<usize>, Hsla)>,
    /// Agent Edits fading out, on the lines in view.
    tints: Vec<(Range<usize>, Hsla)>,
    pub(super) looks: Vec<crate::diagrams::DiagramLook>,
}

impl FrameView {
    /// The view being drawn in `bounds`, scrolled and measured
    /// (`Editor::settle_scroll`).
    fn new(e: &mut Editor, bounds: Bounds<Pixels>, window: &Window) -> Self {
        let (column, scroll_y) = (e.view.column, e.view.scroll_y);
        let geometry = e.view.geometry.clone();
        let n_lines = e.buffer.len_lines();
        let (first, last) = painted_range(&geometry, scroll_y, bounds.size.height, n_lines);
        let bytes = e.buffer.line_start(first)..if last < n_lines {
            e.buffer.line_start(last)
        } else {
            e.buffer.len_bytes()
        };
        let finds = e
            .find_highlights(bytes.clone())
            .into_iter()
            .map(|(r, current)| {
                let c = if current {
                    pal().find_current
                } else {
                    pal().find_match
                };
                (r, c.into())
            })
            .collect();
        let tints = e
            .agent_tints(std::time::Instant::now(), bytes)
            .into_iter()
            .map(|(r, k)| {
                let mut c: Hsla = pal().agent_tint.into();
                c.a = AGENT_TINT_ALPHA * k;
                (r, c)
            })
            .collect();
        let focused = e.view.focus.is_focused(window) && window.is_window_active();
        let reading = e.view.mode == crate::live::ViewMode::Reading;
        let text_left = bounds.left() + px(column.left);
        Self {
            bounds,
            text_left,
            col_right: text_left + px(column.width),
            cut_right: bounds.right() - px(SCROLLBAR_HIT),
            scroll_y,
            geometry,
            lines: first..last,
            reading,
            show_caret: focused && !reading,
            sel: e.sel(),
            marked: e.view.marked.clone(),
            cell_cursor: e.cell_cursor().map(|c| (c.line_of_row(c.row), c.col)),
            cell_sel: e.cell_selection().map(|(_, s)| s),
            drop_hint: e.view.drop_hint,
            finds,
            tints,
            looks: e.block_looks(),
        }
    }

    /// The window y of `line`'s top.
    pub(super) fn top(&self, line: usize) -> Pixels {
        self.bounds.top() + px(PAD) + px(self.geometry.y_of(line)) - self.scroll_y
    }

    /// The Find matches, then the Agent Edit tints, that reach into
    /// `start..end` (with `end` itself if `to_end`), and whether each fades.
    pub(super) fn marks(
        &self,
        start: usize,
        end: usize,
        to_end: bool,
    ) -> impl Iterator<Item = (&(Range<usize>, Hsla), bool)> {
        let finds = finds_over(&self.finds, start, end, to_end).iter();
        let tints = self
            .tints
            .iter()
            .filter(move |(r, _)| start < r.end && (r.start < end || (to_end && r.start == end)));
        finds.map(|f| (f, false)).chain(tints.map(|t| (t, true)))
    }
}

/// A frame as drawn so far.
#[derive(Default)]
pub(super) struct Drawing {
    pub(super) layers: Layers,
    pub(super) lines: Vec<PaintedLine>,
    pub(super) tables: Vec<TableBox>,
    pub(super) remote_buttons: Vec<Bounds<Pixels>>,
    pub(super) diagrams: Vec<DiagramBox>,
    pub(super) code_rows: Vec<CodeRow>,
    /// The code blocks drawn: how far each is scrolled sideways
    /// (`code.rs`), and where it is.
    pub(super) code_sides: Vec<CodeSide>,
    /// The widest line measured this frame of each code block in view.
    pub(super) code_seen: HashMap<BlockKey, Pixels>,
    /// The tables and code blocks drawn that scroll sideways.
    pub(super) wides: Vec<Wide>,
    /// Where the text of lines outside grid tables is drawn, from the text
    /// area's left edge (bullets, checkboxes and quote bars included); table
    /// chrome keeps off it.
    pub(super) content: Vec<Bounds<Pixels>>,
    /// An Agent Edit's tint is drawn in view: only then do frames keep
    /// coming while it fades (`tint_shows`).
    pub(super) tint_shown: bool,
}

impl Drawing {
    /// Veil `line`, outside the block Focus mode lights.
    fn dim(&mut self, s: &FrameView, line: usize) {
        let (y, h) = (s.top(line), px(s.geometry.height(line)));
        match self.layers.dim.last_mut() {
            Some(d) if d.bottom() == y => d.size.height += h,
            _ => self.layers.dim.push(Bounds::new(
                point(s.bounds.left(), y),
                size(s.bounds.size.width, h),
            )),
        }
    }
}

impl Editor {
    /// Draw the math on lines of its own in view, or a view's height from
    /// it: true if any was not drawn before.
    fn want_math_near(&mut self, view_h: Pixels) -> bool {
        let g = self.geometry_rc();
        let n_lines = self.buffer.len_lines();
        let y = self.view.scroll_y;
        let (near, _) = painted_range(&g, y - view_h, view_h, n_lines);
        let (_, far) = painted_range(&g, y + view_h, view_h, n_lines);
        drop(g);
        self.want_math(near..far)
    }

    /// Draw the view `view`, which is resident, in `bounds`.
    pub(super) fn draw_frame(
        &mut self,
        view: crate::views::ViewId,
        bounds: Bounds<Pixels>,
        hitbox: Hitbox,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Prepaint {
        self.attach_images(cx);
        self.attach_diagrams(cx);
        self.attach_math(cx);
        // A file drag that left the window, or was dropped elsewhere,
        // sends this Editor nothing more.
        if !cx.has_active_drag() {
            self.view.drop_hint = None;
        }
        let column = Column::for_canvas(f32::from(bounds.size.width), self.view.mode.rendered());
        self.view.column = column;
        // Block image heights depend on the column and the display.
        self.view.metrics = (column.width, window.scale_factor());
        // The last frame's layout holds the geometry it was painted with:
        // let it go, so measuring changes this one in place.
        let painted_at = self.view.layout.take().map(|l| l.scroll_y);
        drop(self.geometry_rc());
        let view_h = bounds.size.height;
        // Math about to be in view, before anything is measured: its lines
        // change height once it is drawn.
        for _ in 0..3 {
            if !self.want_math_near(view_h) {
                break;
            }
        }
        let mut frame = Frame::new();
        self.settle_scroll(view_h, window, &mut frame);
        if self.want_math_near(view_h) {
            // It scrolled to math not drawn before, which changed the
            // heights of lines just measured: measure them again.
            drop(self.geometry_rc());
            frame = Frame::new();
            self.settle_scroll(view_h, window, &mut frame);
            // Math that is still not drawn: the next frame has it.
            window.request_animation_frame();
        }

        let s = FrameView::new(self, bounds, window);
        if painted_at.is_some_and(|y| y != s.scroll_y) {
            // Scrolled by the keyboard, the scrollbar or the caret: the
            // block under the pointer moved with the text; the next mouse
            // move finds it again.
            self.view.code_hover = None;
            self.view.link_hover = None;
        }
        self.view.scroll_anchor = Some(self.anchor_at(s.lines.start, view_h));

        // Focus mode: the lines outside the caret's block are dimmed.
        let lit = self.focus_lines();
        // Which code blocks wrap, as the text is now, for `code_boxes`.
        self.carry_side_scrolls();
        let mut d = Drawing {
            code_seen: self.code_seen(&frame),
            ..Drawing::default()
        };
        for line in s.lines.clone() {
            if s.geometry.hidden(line) {
                continue;
            }
            if lit.as_ref().is_some_and(|l| !l.contains(&line)) {
                d.dim(&s, line);
            }
            // Every line in view was measured; should one not have been, it
            // is shaped now as it is.
            let (view, rows, cells) = match frame.remove(&line) {
                Some(m) => m,
                None => self.shape_line(line, window),
            };
            if view.table.is_some() {
                d.table_row(self, &s, line, view, cells, window);
            } else {
                d.text_line(self, &s, line, view, rows, window);
            }
        }
        d.code_bars(self, &s, view);
        let code_boxes = d.code_boxes(self, &s, window);
        // A tint in view keeps fading: the next frame repaints it.
        if d.tint_shown {
            window.request_animation_frame();
        }
        d.table_chrome(self, &s, view);

        // Code the lines drawn asked to have highlighted.
        self.spawn_highlights(cx);
        // Diagrams in view or a view's height from it.
        let n_lines = self.buffer.len_lines();
        let (near, _) = painted_range(&s.geometry, s.scroll_y - view_h, view_h, n_lines);
        let (_, far) = painted_range(&s.geometry, s.scroll_y + view_h, view_h, n_lines);
        self.want_diagrams(near..far, cx.entity_id());

        let total = px(s.geometry.y_of(n_lines) + 2.0 * PAD);
        let max_scroll = (total - view_h).max(px(0.));
        Prepaint {
            layers: d.layers,
            layout: CanvasLayout {
                appearance: crate::appearance::appearance(),
                bounds,
                lines: d.lines,
                geometry: s.geometry,
                scroll_y: s.scroll_y,
                max_scroll,
                page_lines: ((view_h / px(LINE_H)).floor() as usize).max(1),
                tables: d.tables,
                remote_buttons: d.remote_buttons,
                code_boxes,
                diagrams: d.diagrams,
                wides: d.wides,
                hitbox: hitbox.clone(),
                text_left: s.text_left,
                scrollbar: Scrollbar::new(bounds, total, s.scroll_y, max_scroll),
            },
            hitbox,
        }
    }
}

/// The lines painted at `scroll_y` in a view `view_h` tall: `first..last`.
pub(super) fn painted_range(
    g: &Geometry,
    scroll_y: Pixels,
    view_h: Pixels,
    n_lines: usize,
) -> (usize, usize) {
    let pad = px(PAD);
    let first = g.line_at(f32::from(scroll_y - pad), n_lines);
    let mut last = (g.line_at(f32::from(scroll_y + view_h - pad), n_lines) + 1).min(n_lines);
    // A Diagram's hidden lines come with its header row.
    while last < n_lines && g.hidden(last) {
        last += 1;
    }
    (first, last)
}

/// The Find matches (sorted, disjoint) that reach into `start..end` (with
/// `end` itself if `to_end`), found by binary search: a frame looks them up
/// for every line it draws.
pub(super) fn finds_over<T>(
    finds: &[(Range<usize>, T)],
    start: usize,
    end: usize,
    to_end: bool,
) -> &[(Range<usize>, T)] {
    let from = finds.partition_point(|(r, _)| r.end <= start);
    let rest = finds.get(from..).unwrap_or_default();
    let n = rest.partition_point(|(r, _)| r.start < end || (to_end && r.start == end));
    rest.get(..n).unwrap_or_default()
}
