//! Scrolling a block sideways: a grid table too wide for the text column
//! (`table.rs`), a code block whose lines don't wrap (`code.rs`), or a
//! Diagram's picture (`paint.rs`). Each
//! view keeps how far each such block is scrolled, known by its kind and
//! first byte and carried through edits. It is never saved.

use super::*;

/// What kind of block is scrolled sideways. A Diagram's source and its
/// picture start at the same byte, so the kind is part of a block's key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Sideways {
    Table,
    Code,
    /// A Diagram's picture, which never shrinks past
    /// [`crate::diagrams::MIN_SCALE`].
    Diagram,
}

/// A block scrolled sideways: its kind and its first byte.
pub(crate) type BlockKey = (Sideways, usize);

/// How far each block of a view is scrolled sideways; a block not listed
/// is not scrolled. And the code blocks the view wraps instead, by their
/// first byte (`code.rs`).
#[derive(Debug, Default)]
pub(crate) struct SideScrolls {
    /// The text `at` and `wrapped` are in.
    revision: u64,
    pub(super) at: Vec<(BlockKey, Pixels)>,
    pub(super) wrapped: Vec<usize>,
}

/// Where a block starting at `at` starts after `removed` bytes at `start`
/// were replaced by `inserted`, a line break last if `pushed`; false if the
/// block is gone.
fn carried(at: &mut usize, start: usize, removed: usize, inserted: usize, pushed: bool) -> bool {
    // Lines inserted at a block's first byte push it down; other text
    // there joins its first line.
    if (*at >= start + removed && *at > start) || (*at == start && pushed) {
        *at = *at - removed + inserted;
        return true;
    }
    // Its first byte was replaced: by the block written anew (an edit of a
    // table's header, a Structural Table Edit), which is about as long, or
    // the block is gone and what comes after it must not take its place.
    *at < start || (*at == start && inserted * 2 >= removed)
}

/// A sideways scrollbar's thumb being dragged: in which view, which block,
/// from where, how far it was scrolled then, and how far it scrolls for
/// each pixel the thumb moves.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SideBarDrag {
    pub view: crate::views::ViewId,
    pub(super) key: BlockKey,
    from_x: Pixels,
    scroll_x: Pixels,
    per_px: f32,
}

/// The height of a sideways scrollbar, and the room it takes, all of which
/// can be pressed.
pub(super) const SIDE_BAR_H: f32 = 5.0;
pub(super) const SIDE_BAR_HIT: f32 = 9.0;
/// How near a scrolled block's edge the caret may get before it scrolls.
pub(super) const SIDE_MARGIN: f32 = 40.0;

/// A block that can be scrolled sideways, as painted, in window
/// coordinates: what shows of it, how far it can be scrolled, and
/// its scrollbar. Kept for the wheel and the bar.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Wide {
    pub(super) key: BlockKey,
    pub(super) left: Pixels,
    pub(super) right: Pixels,
    pub(super) top: Pixels,
    pub(super) bottom: Pixels,
    pub(super) max_x: Pixels,
    pub(super) bar: Scrollbar,
}

/// The scrollbar of a block showing `left..right`, scrolled to `scroll_x`
/// of `max_x`, at `y`: under a table, inside a code block's last row.
pub(super) fn side_bar(
    left: Pixels,
    right: Pixels,
    y: Pixels,
    scroll_x: Pixels,
    max_x: Pixels,
) -> Scrollbar {
    let w = right - left;
    let track = Bounds::new(point(left, y), size(w, px(SIDE_BAR_HIT)));
    let thumb_w = (w * (w / (w + max_x))).max(px(THUMB_MIN)).min(w);
    let x = left + (w - thumb_w) * (scroll_x / max_x);
    let thumb = Bounds::new(
        point(x, y + px((SIDE_BAR_HIT - SIDE_BAR_H) / 2.)),
        size(thumb_w, px(SIDE_BAR_H)),
    );
    Scrollbar { track, thumb }
}

/// The thumb of `bar`, drawn: brighter while it is dragged (`hot`).
pub(super) fn side_thumb(bar: &Scrollbar, hot: bool) -> PaintQuad {
    quad(
        bar.thumb,
        px(SIDE_BAR_H / 2.),
        if hot { pal().thumb_hot } else { pal().thumb },
        px(0.),
        transparent_black(),
        BorderStyle::Solid,
    )
}

/// How far to scroll a block showing `w` of its width, scrolled to `was`
/// of `max`, to bring `x` (from its unscrolled left) into view.
pub(super) fn follow(x: Pixels, w: Pixels, was: Pixels, max: Pixels) -> Pixels {
    let margin = px(SIDE_MARGIN).min(w / 4.);
    was.max(x + margin - w).min(x - margin).clamp(px(0.), max)
}

impl Editor {
    /// How far block `key` was last scrolled, which may be further than it
    /// now goes. A painted block says how far it was when drawn: several
    /// events can come between two paints.
    pub(super) fn scrolled_to(&mut self, key: BlockKey) -> Pixels {
        self.carry_side_scrolls();
        let at = self.view.side_scrolls.at.iter().find(|s| s.0 == key);
        at.map_or(px(0.), |s| s.1)
    }

    /// Scroll block `key` sideways to `x`.
    pub(super) fn scroll_side_to(&mut self, key: BlockKey, x: Pixels) {
        self.carry_side_scrolls();
        let at = &mut self.view.side_scrolls.at;
        at.retain(|s| s.0 != key);
        if x > px(0.) {
            at.push((key, x));
        }
    }

    /// Bring `side_scrolls` up to date with the text.
    pub(super) fn carry_side_scrolls(&mut self) {
        let now = self.buffer.revision();
        let s = &mut self.view.side_scrolls;
        if s.revision == now {
            return;
        }
        if !s.at.is_empty() || !s.wrapped.is_empty() {
            match self.buffer.edits_since(s.revision) {
                Some(edits) => {
                    for (start, removed, inserted) in edits {
                        // The text is as it is now, not as it was after
                        // this edit, but between two paints there is
                        // seldom more than one.
                        let pushed = removed == 0
                            && inserted > 0
                            && self.buffer.bytes_from(start + inserted - 1).next() == Some(b'\n');
                        let carry = |at: &mut usize| carried(at, start, removed, inserted, pushed);
                        s.at.retain_mut(|((_, at), _)| carry(at));
                        s.wrapped.retain_mut(carry);
                    }
                }
                None => {
                    s.at.clear();
                    s.wrapped.clear();
                }
            }
        }
        s.revision = now;
    }

    /// Block `key`'s scrollbar thumb is being dragged in view `view`.
    pub(super) fn side_bar_hot(&self, view: crate::views::ViewId, key: BlockKey) -> bool {
        self.side_bar_drag
            .is_some_and(|d| d.view == view && d.key == key)
    }

    /// The painted block that scrolls sideways at `p`: over it, or (with
    /// `bar_only`, only) on its scrollbar.
    fn wide_at(&self, p: Point<Pixels>, bar_only: bool) -> Option<Wide> {
        let l = self.view.layout.as_ref()?;
        l.wides.iter().copied().find(|b| {
            let over = b.left <= p.x && p.x < b.right && b.top <= p.y && p.y < b.bottom;
            b.bar.track.contains(&p) || (over && !bar_only)
        })
    }

    /// The wheel turned by `dx` sideways at `p`: scroll the block there.
    /// False if there is none.
    pub(super) fn wheel_sideways(&mut self, p: Point<Pixels>, dx: Pixels) -> bool {
        let Some(b) = self.wide_at(p, false) else {
            return false;
        };
        let was = self.scrolled_to(b.key).min(b.max_x);
        self.scroll_side_to(b.key, (was - dx).clamp(px(0.), b.max_x));
        true
    }

    /// A press at `p` on a sideways scrollbar in view `view`: as
    /// `scrollbar_down` for the Document's.
    pub(super) fn side_bar_down(&mut self, view: crate::views::ViewId, p: Point<Pixels>) -> bool {
        let Some(b) = self.wide_at(p, true) else {
            return false;
        };
        let (bar, w) = (b.bar, b.right - b.left);
        let scroll_x = self.scrolled_to(b.key).min(b.max_x);
        if bar.thumb.left() <= p.x && p.x < bar.thumb.right() {
            let room = (w - bar.thumb.size.width).max(px(1.));
            self.side_bar_drag = Some(SideBarDrag {
                view,
                key: b.key,
                from_x: p.x,
                scroll_x,
                per_px: b.max_x / room,
            });
        } else {
            let page = if p.x < bar.thumb.left() { -w } else { w };
            self.scroll_side_to(b.key, (scroll_x + page * 0.8).clamp(px(0.), b.max_x));
        }
        true
    }

    /// Follow a dragged sideways scrollbar thumb to `p`. True if it
    /// scrolled.
    pub(super) fn drag_side_bar(&mut self, p: Point<Pixels>) -> bool {
        let Some(d) = self.side_bar_drag else {
            return false;
        };
        let found = self
            .view
            .layout
            .as_ref()
            .and_then(|l| l.wides.iter().find(|b| b.key == d.key))
            .map(|b| b.max_x);
        let Some(max) = found else {
            return false;
        };
        let to = (d.scroll_x + (p.x - d.from_x) * d.per_px).clamp(px(0.), max);
        let was = self.scrolled_to(d.key);
        self.scroll_side_to(d.key, to);
        to != was
    }
}
