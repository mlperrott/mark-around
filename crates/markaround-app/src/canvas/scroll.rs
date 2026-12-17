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
    pub(super) scroll_y: Pixels,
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
