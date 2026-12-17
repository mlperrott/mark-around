//! Fenced code blocks on the canvas: their background and badge, and the
//! buttons that copy the code or open a Diagram's menu.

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
}

/// What of a fenced code block is under the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CodeHit {
    Block,
    Copy,
    /// The button that opens a Diagram's menu.
    Menu,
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
/// Space between Front Matter's fence, which shows, and its badge.
const BADGE_GAP: f32 = 8.0;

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
            let mut p = l.line_end();
            if !l.view.display.is_empty() {
                p.x += px(BADGE_GAP);
            }
            let cut = Some((s.bounds.left(), s.col_right));
            self.layers.lines.push((p, l.row_h, shaped, cut));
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
        // The button fits its wider label.
        let copy_w = shape_small("Copied", pal().muted, window).width + px(2. * COPY_PAD);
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
                }),
            }
            if let Some(b) = boxes.last_mut().filter(|_| r.header) {
                let line = e.buffer.line_of(b.block.start);
                let drawn = s.looks.iter().any(|l| l.current && l.lines.contains(&line));
                b.place_buttons(r.top, r.bottom, copy_w, drawn);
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
        for (r, hit, label) in [(copy, CodeHit::Copy, label)].into_iter().chain(menu) {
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

impl CodeBox {
    /// Place the buttons in the header row, `top` to `bottom`: one to copy,
    /// `copy_w` wide, and if the block is a Diagram `drawn`, its menu's.
    fn place_buttons(&mut self, top: Pixels, bottom: Pixels, copy_w: Pixels, drawn: bool) {
        let row = (bottom - top).min(px(LINE_H));
        let y = top + (row - px(COPY_H)) / 2.;
        let mut right = self.right - px(COPY_PAD);
        if drawn && right - px(MENU_W + MENU_GAP) - copy_w >= self.left {
            let at = point(right - px(MENU_W), y);
            self.menu = Some(Bounds::new(at, size(px(MENU_W), px(COPY_H))));
            right -= px(MENU_W + MENU_GAP);
        }
        let x = right - copy_w;
        // In a pane too narrow for it, no button: one sticking out of the
        // block would be cut off.
        self.button = (x >= self.left).then(|| Bounds::new(point(x, y), size(copy_w, px(COPY_H))));
    }
}
