//! The canvas's scrollbar, and what holds a view's scroll position while the
//! text changes above it.

use super::*;

/// The vertical scrollbar as painted: its track along the canvas's right
/// edge, and the thumb in it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Scrollbar {
    pub track: Bounds<Pixels>,
    pub thumb: Bounds<Pixels>,
}

/// The scrollbar's width (it is hit a little wider), its thumb's least
/// height and its colours.
pub(super) const SCROLLBAR_W: f32 = 6.0;
pub(super) const SCROLLBAR_HIT: f32 = 12.0;
pub(super) const THUMB_MIN: f32 = 24.0;

impl Scrollbar {
    /// The scrollbar of a canvas `bounds` scrolled to `scroll_y` of
    /// `max_scroll`, its content `total` tall. None when it all fits.
    pub(super) fn new(
        bounds: Bounds<Pixels>,
        total: Pixels,
        scroll_y: Pixels,
        max_scroll: Pixels,
    ) -> Option<Self> {
        let view_h = bounds.size.height;
        if max_scroll <= px(0.) || total <= view_h {
            return None;
        }
        let track = Bounds::from_corners(
            point(bounds.right() - px(SCROLLBAR_HIT), bounds.top()),
            bounds.bottom_right(),
        );
        let thumb_h = (view_h * (view_h / total)).max(px(THUMB_MIN)).min(view_h);
        let y = bounds.top() + (view_h - thumb_h) * (scroll_y / max_scroll).clamp(0., 1.);
        let thumb = Bounds::new(
            point(bounds.right() - px(SCROLLBAR_W + 3.), y),
            size(px(SCROLLBAR_W), thumb_h),
        );
        Some(Self { track, thumb })
    }

    /// How far the Document scrolls for the thumb moving `dy`.
    fn scroll_for(&self, dy: Pixels, max_scroll: Pixels) -> Pixels {
        let room = self.track.size.height - self.thumb.size.height;
        if room <= px(0.) {
            return px(0.);
        }
        dy * (max_scroll / room)
    }
}

/// A scrollbar thumb being dragged: in which view, from where, and the
/// scroll offset then.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScrollDrag {
    pub view: crate::views::ViewId,
    from_y: Pixels,
    scroll_y: Pixels,
}

/// Where a view's scroll position is held between frames: the top of the
/// line at the top of the view, as a byte offset, so it holds through
/// edits and through lines above changing height (a resize re-wraps
/// them, painting measures rows that were estimated).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ScrollAnchor {
    /// The start of that line, in the text at `revision`.
    pub(super) offset: usize,
    pub(super) revision: u64,
    /// The scroll offset less that line's top.
    pub(super) dy: f32,
    /// The scroll offset the frame ended with: anything since was the
    /// user scrolling.
    pub(super) scroll_y: Pixels,
    /// How tall the view was.
    pub(super) view_h: Pixels,
    /// The start of the caret's line, if it was in view, and `dy` for it:
    /// an edit at the caret holds that line instead, so what is typed
    /// stays put when it changes the height of the lines above.
    pub(super) caret: Option<(usize, f32)>,
}

impl ScrollAnchor {
    /// The line to hold still, and the scroll offset less its top. `edited`:
    /// the user is typing, which holds the caret's line if it was in view
    /// and nothing before it was edited. Otherwise (Backspace joined it to
    /// the line above, a table was rewritten, Undo went elsewhere) the top
    /// line is held. None if the edits since are no longer known.
    pub(super) fn held(&self, e: &Editor, edited: bool) -> Option<(usize, f32)> {
        let b = &e.buffer;
        let shown = |o: usize| e.view.geometry.shown_line(b.line_of(o));
        if let Some((offset, dy)) = self.caret.filter(|_| edited) {
            // Then it is still where the line starts.
            let after = b
                .edits_since(self.revision)
                .is_some_and(|mut edits| edits.all(|(start, _, _)| start >= offset));
            if after && e.view.caret >= offset {
                return Some((shown(offset), dy));
            }
        }
        let mut o = [self.offset];
        let known = self.revision == b.revision() || b.map_offsets_before(self.revision, &mut o);
        (known && o[0] <= b.len_bytes()).then(|| (shown(o[0]), self.dy))
    }
}

impl Editor {
    /// Settle where the view, `view_h` tall, is scrolled for this frame, and
    /// measure the lines in view into `frame`.
    pub(super) fn settle_scroll(&mut self, view_h: Pixels, window: &mut Window, frame: &mut Frame) {
        let before = self.view.scroll_y;
        // How tall the view was, if nothing has scrolled it since and the
        // caret's line was in it.
        let was = self
            .view
            .scroll_anchor
            .filter(|a| a.caret.is_some() && a.scroll_y == before)
            .map(|a| a.view_h);
        let mut keep = self.hold_anchor();
        // With a line held, not clamped until what is in view is measured:
        // by the estimates, the held line may seem to need a scroll offset
        // past either end.
        if keep.is_none() {
            self.view.scroll_y = before.clamp(px(0.), self.max_scroll(view_h));
        }
        // A request to scroll to the top dropped before it was met
        // (`follow_caret` cleared) must not apply to a later one.
        if !self.view.follow_caret {
            self.view.reveal_top = false;
        }
        if was.is_some_and(|was| self.caret_cut_off(was, view_h, window, frame)) {
            self.view.follow_caret = true;
        }
        let mut scrolled_x = false;
        // Wait for a real viewport before consuming the request.
        if self.view.follow_caret && view_h > px(0.) {
            let line = self.scroll_to_caret(keep, view_h, window, frame);
            self.view.follow_caret = false;
            // Measuring what is around it must not move it.
            keep = Some(line);
            // Nor sideways, in a wide table or code block.
            scrolled_x = self.follow_caret_in_table(line, frame, window)
                || self.follow_caret_in_code(line, frame, window);
        }
        self.measure_in_view(keep, view_h, window, frame);
        // Keep the IME candidate window next to the text when it moves.
        if self.view.marked.is_some() && (scrolled_x || self.view.scroll_y != before) {
            window.invalidate_character_coordinates();
        }
    }

    /// The caret's row was in the view while it was `was` tall, and is not
    /// now it is `view_h`: a banner, a Notice or the Find Bar came up, or
    /// the window was made shorter.
    fn caret_cut_off(
        &mut self,
        was: Pixels,
        view_h: Pixels,
        window: &Window,
        frame: &mut Frame,
    ) -> bool {
        if view_h >= was || view_h <= px(0.) {
            return false;
        }
        let line = self
            .view
            .geometry
            .shown_line(self.buffer.line_of(self.view.caret));
        self.measure(line, window, frame);
        let row = self.caret_row(line, frame);
        let g = &self.view.geometry;
        let row_h = g.row_h(line);
        let top = px(g.y_of(line) + PAD + row_h * row as f32) - self.view.scroll_y;
        let bottom = top + px(row_h);
        top >= px(0.) && bottom <= was && bottom > view_h
    }

    /// The line that was at the top stays there, through edits and lines
    /// above it changing height (re-wrapped, measured); while typing, the
    /// caret's line does. Returns the line held.
    fn hold_anchor(&mut self) -> Option<usize> {
        let a = self.view.scroll_anchor.take()?;
        let edited = self.view.follow_caret && a.revision != self.buffer.revision();
        let (line, dy) = a.held(self, edited)?;
        let top = self.view.geometry.y_of(line);
        self.view.scroll_y = px(top + dy) + (self.view.scroll_y - a.scroll_y);
        Some(line)
    }

    /// Scroll the caret into view, or to the top of it if asked to
    /// (`reveal_top`), from where `keep` is held. Returns the line it shows
    /// on.
    fn scroll_to_caret(
        &mut self,
        keep: Option<usize>,
        view_h: Pixels,
        window: &Window,
        frame: &mut Frame,
    ) -> usize {
        // Where the caret is on screen depends on the lines between it and
        // the held one, which an edit put back to estimates: measure what is
        // in view first, or the view would jump by how far off they are.
        // Not for a jump to the top of the view, wherever it is.
        if keep.is_some() && !self.view.reveal_top {
            self.measure_in_view(keep, view_h, window, frame);
        }
        // In a Diagram drawn in Reading Mode, its header row.
        let line = self.buffer.line_of(self.view.caret);
        let caret_line = self.view.geometry.shown_line(line);
        self.measure(caret_line, window, frame);
        let row = self.caret_row(caret_line, frame);
        let g = &self.view.geometry;
        let row_h = px(g.row_h(caret_line));
        let line_top = px(g.y_of(caret_line) + PAD);
        let caret_top = line_top + row_h * row as f32;
        // Keep a margin, but never more than fits around one row.
        let margin = px(PAD).min(((view_h - row_h) / 2.).max(px(0.)));
        // Of a Diagram, the whole picture if there is room.
        let caret_h = if line == caret_line {
            row_h
        } else {
            px(g.height(caret_line)).min(view_h - margin * 2.)
        };
        let mut y = self.view.scroll_y;
        if std::mem::take(&mut self.view.reveal_top) {
            // A jump to a heading (the Outline): its line at the top.
            y = line_top - margin;
        } else if caret_top - margin < y {
            y = caret_top - margin;
        } else if caret_top + caret_h + margin > y + view_h {
            y = caret_top + caret_h + margin - view_h;
        }
        self.view.scroll_y = y.clamp(px(0.), self.max_scroll(view_h));
        caret_line
    }

    /// What holds the view, `view_h` tall with line `first` at its top, where
    /// it is until the next frame.
    pub(super) fn anchor_at(&self, first: usize, view_h: Pixels) -> ScrollAnchor {
        let (g, b, scroll_y) = (&self.view.geometry, &self.buffer, self.view.scroll_y);
        let held = |line| (b.line_start(line), f32::from(scroll_y) - g.y_of(line));
        let caret_line = g.shown_line(b.line_of(self.view.caret));
        let (offset, dy) = held(first);
        ScrollAnchor {
            offset,
            revision: b.revision(),
            dy,
            scroll_y,
            view_h,
            caret: self
                .line_in_view(caret_line, view_h)
                .then(|| held(caret_line)),
        }
    }

    /// The furthest a view `view_h` tall scrolls.
    pub(super) fn max_scroll(&self, view_h: Pixels) -> Pixels {
        let end = self.view.geometry.y_of(self.buffer.len_lines());
        (px(end + 2.0 * PAD) - view_h).max(px(0.))
    }

    /// Some of `line` is in a view `view_h` tall.
    pub(super) fn line_in_view(&self, line: usize, view_h: Pixels) -> bool {
        let g = &self.view.geometry;
        px(g.y_of(line) + PAD) < self.view.scroll_y + view_h
            && px(g.y_of(line) + g.height(line) + PAD) > self.view.scroll_y
    }

    /// A press at `p` on view `view`'s scrollbar: on the thumb it starts a
    /// drag, elsewhere on the track it scrolls a page that way. False off
    /// the scrollbar.
    pub(super) fn scrollbar_down(&mut self, view: crate::views::ViewId, p: Point<Pixels>) -> bool {
        let Some((sb, max, view_h)) = self
            .view
            .layout
            .as_ref()
            .and_then(|l| Some((l.scrollbar?, l.max_scroll, l.bounds.size.height)))
        else {
            return false;
        };
        if !sb.track.contains(&p) {
            return false;
        }
        if sb.thumb.top() <= p.y && p.y < sb.thumb.bottom() {
            self.scrollbar_drag = Some(ScrollDrag {
                view,
                from_y: p.y,
                scroll_y: self.view.scroll_y,
            });
        } else {
            let page = (view_h - px(LINE_H)).max(px(LINE_H));
            let to = if p.y < sb.thumb.top() {
                self.view.scroll_y - page
            } else {
                self.view.scroll_y + page
            };
            self.view.scroll_y = to.clamp(px(0.), max);
        }
        true
    }

    /// Follow a dragged scrollbar thumb to `p`. True if the view scrolled.
    pub(super) fn drag_scrollbar(&mut self, p: Point<Pixels>) -> bool {
        let (Some(d), Some(l)) = (self.scrollbar_drag, self.view.layout.as_ref()) else {
            return false;
        };
        let Some(sb) = l.scrollbar else {
            return false;
        };
        let to =
            (d.scroll_y + sb.scroll_for(p.y - d.from_y, l.max_scroll)).clamp(px(0.), l.max_scroll);
        if to == self.view.scroll_y {
            return false;
        }
        self.view.scroll_y = to;
        true
    }
}
