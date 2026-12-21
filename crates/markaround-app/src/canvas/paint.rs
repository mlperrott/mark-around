//! The shapes under and over the text that its lines share: fades, carets,
//! chips, images and Diagrams.

use super::*;

/// How strongly the veil over an out-of-date Diagram covers it.
const STALE_ALPHA: f32 = 0.55;

/// An alert's colour.
pub(super) fn alert_color(kind: Alert) -> Rgba {
    let p = pal();
    match kind {
        Alert::Note => p.alert_note,
        Alert::Tip => p.alert_tip,
        Alert::Important => p.alert_important,
        Alert::Warning => p.alert_warning,
        Alert::Caution => p.alert_caution,
    }
}

/// Cut `quads` off at `right`: nothing of them is drawn past it.
pub(super) fn clip_right(quads: &mut [PaintQuad], right: Pixels) {
    for q in quads {
        let b = &mut q.bounds;
        if b.right() > right {
            b.size.width = (right - b.left()).max(px(0.));
        }
    }
}

/// Cut `quads` off at `left`: nothing of them is drawn before it.
pub(super) fn clip_left(quads: &mut [PaintQuad], left: Pixels) {
    for q in quads {
        let b = &mut q.bounds;
        if b.left() < left {
            b.size.width = (b.right() - left).max(px(0.));
            b.origin.x = left;
        }
    }
}

/// The same as [`cut_fade`] over the first stretch, from `left`, of a table
/// scrolled sideways.
pub(super) fn cut_fade_left(left: Pixels, top: Pixels, h: Pixels, bg: Rgba) -> PaintQuad {
    let solid: Hsla = bg.into();
    let clear = Hsla { a: 0., ..solid };
    fill(
        Bounds::from_corners(point(left, top), point(left + px(28.), top + h)),
        linear_gradient(
            90.,
            linear_color_stop(solid, 0.),
            linear_color_stop(clear, 1.),
        ),
    )
}

/// A fade over the last stretch of a line cut off at `right`, so it
/// shows there is more.
pub(super) fn cut_fade(right: Pixels, top: Pixels, h: Pixels, bg: Rgba) -> PaintQuad {
    let solid: Hsla = bg.into();
    let clear = Hsla { a: 0., ..solid };
    fill(
        Bounds::from_corners(point(right - px(28.), top), point(right, top + h)),
        linear_gradient(
            90.,
            linear_color_stop(clear, 0.),
            linear_color_stop(solid, 1.),
        ),
    )
}

/// The caret at `at`, in a row `h` tall.
pub(super) fn caret_quad(at: Point<Pixels>, h: Pixels) -> PaintQuad {
    fill(Bounds::new(at, size(px(2.0), h)), pal().caret)
}

/// Where dragged files would go: at `at`, in a row `h` tall.
pub(super) fn drop_caret_quad(at: Point<Pixels>, h: Pixels) -> PaintQuad {
    let at = point(at.x - px(1.0), at.y);
    fill(Bounds::new(at, size(px(3.0), h)), pal().drop_caret)
}

/// The line under an IME composition, from `left` to `right` in a row that
/// ends at `bottom`: never too short to see.
pub(super) fn underline(left: Pixels, right: Pixels, bottom: Pixels) -> PaintQuad {
    fill(
        Bounds::from_corners(
            point(left, bottom - px(3.0)),
            point(right.max(left + px(1.0)), bottom - px(2.0)),
        ),
        pal().text,
    )
}

/// Padding on each side of a chip's text.
const CHIP_PAD: f32 = 10.0;

/// A chip at `at` for text `text_w` wide, no wider than the column
/// (`col_w`): its box, and where its text is cut off (its inner right
/// edge, never left of its border) when the text is too long to fit.
pub(super) fn chip_bounds(
    at: Point<Pixels>,
    text_w: Pixels,
    col_w: Pixels,
) -> (Bounds<Pixels>, Option<Pixels>) {
    let want = text_w + px(2. * CHIP_PAD);
    let b = Bounds::new(at, size(want.min(col_w), px(crate::images::CHIP_H)));
    let inner = b.left() + px(1.);
    (
        b,
        (want > col_w).then(|| (b.right() - px(CHIP_PAD)).max(inner)),
    )
}

/// The fade over chip `b`'s text where it is cut off at `cut`, inside the
/// chip's border, which stays drawn: narrower than usual in a narrow
/// chip, and none when there is no room.
pub(super) fn chip_fade(b: Bounds<Pixels>, cut: Pixels, bg: Rgba) -> Option<PaintQuad> {
    let mut q = cut_fade(cut, b.top() + px(1.), b.size.height - px(2.), bg);
    let inner = b.left() + px(1.);
    if q.bounds.left() < inner {
        q.bounds = Bounds::from_corners(point(inner, q.bounds.top()), q.bounds.bottom_right());
    }
    (q.bounds.right() > q.bounds.left()).then_some(q)
}

/// `p` moved to the nearest device pixel, so a picture drawn for this
/// display is shown as sharp as it is.
fn on_pixels(p: Point<Pixels>, window: &Window) -> Point<Pixels> {
    let k = window.scale_factor();
    let snap = |v: Pixels| px((f32::from(v) * k).round() / k);
    point(snap(p.x), snap(p.y))
}

/// The pictures of `maths`, each a character of text shaped as `rows` from
/// display offset `from`, whose row `r` starts at `row_at(r)` and is `row_h`
/// tall: on the text's baseline, or as near as keeps them in their row.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_math(
    maths: &[crate::preview::MathAt],
    rows: &Rows,
    from: usize,
    row_at: impl Fn(usize) -> Point<Pixels>,
    row_h: Pixels,
    cut: Option<(Pixels, Pixels)>,
    window: &Window,
    layers: &mut Layers,
) {
    for m in maths {
        let Some((row, x, shaped)) = m.disp.checked_sub(from).and_then(|d| rows.glyph_at(d)) else {
            continue;
        };
        let (p, at) = (&m.picture, row_at(row));
        let (up, down) = (px(p.ascent), px(p.descent));
        // As GPUI places a line's text in its row.
        let base = (row_h - shaped.ascent - shaped.descent) / 2. + shaped.ascent;
        let base = base.min(row_h - down).max(up);
        let pad = px(p.pad);
        let corner = point(at.x + x - pad, at.y + base - up - pad);
        let b = Bounds::new(
            on_pixels(corner, window),
            size(px(p.width) + pad * 2., up + down + pad * 2.),
        );
        layers.images.push((b, p.image.clone(), cut));
    }
}

/// Draw what is under a Diagram's or math's line, as `d` says: its picture and why
/// its source can't be drawn, in `at`, the block's background there. The
/// block's text starts at `left`. `tint` covers a picture that holds a match
/// or is selected. A picture wider than its place is scrolled sideways and
/// cut off at the place's sides: what can be scrolled is returned, its
/// scrollbar kept above `view_bottom`.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_diagram(
    e: &mut Editor,
    d: &crate::diagrams::DiagramLook,
    at: Bounds<Pixels>,
    left: Pixels,
    view_bottom: Pixels,
    tint: Option<Hsla>,
    window: &Window,
    layers: &mut Layers,
) -> Option<Wide> {
    use crate::diagrams::{ERROR_H, PAD};
    let mut wide = None;
    // No room at all in a pane too narrow: as a code line, nothing shows.
    if d.picture_h() > 0.0 && at.right() > at.left() {
        let (w, h) = d.size;
        let x = left + px(d.x);
        // Room past its right edge, as before its left; none to scroll in
        // a place narrower than its indent, or by a rounding error.
        let max_x = (x + px(w) + px(CODE_INSET) - at.right()).max(px(0.));
        let scrolls = max_x > px(0.5) && at.right() > x;
        let key = (Sideways::Diagram, e.buffer.line_start(d.lines.start));
        let scroll_x = if scrolls {
            e.scrolled_to(key).min(max_x)
        } else {
            px(0.)
        };
        let place = Bounds::new(point(x - scroll_x, at.top() + px(PAD)), size(px(w), px(h)));
        let sides = scrolls.then_some((at.left(), at.right()));
        // What shows of it, for the veil and tint.
        let shown = match sides {
            Some((l, r)) => Bounds::from_corners(
                point(place.left().max(l), place.top()),
                point(place.right().min(r), place.bottom()),
            ),
            None => place,
        };
        if let Some(source) = &d.math {
            layers
                .images
                .extend(e.math_pixels(source, d.size).map(|(image, pad)| {
                    let grown = size(
                        place.size.width + px(2. * pad),
                        place.size.height + px(2. * pad),
                    );
                    let at = point(place.left() - px(pad), place.top() - px(pad));
                    (Bounds::new(on_pixels(at, window), grown), image, sides)
                }));
        } else {
            layers
                .images
                .extend(e.diagram_pixels(d).map(|image| (place, image, sides)));
        }
        if shown.size.width > px(0.) {
            if d.stale {
                let veil: Hsla = if d.math.is_some() {
                    pal().background.into()
                } else {
                    pal().code_block_bg.into()
                };
                layers.over.push(fill(shown, veil.opacity(STALE_ALPHA)));
            }
            layers.over.extend(tint.map(|t| fill(shown, t)));
        }
        if scrolls {
            // In the padding under the picture, or the view's bottom while
            // that is out of view, as a code block's is.
            let bottom = at.top() + px(d.picture_h());
            let y = (bottom.min(view_bottom) - px(SIDE_BAR_HIT)).max(at.top());
            let bar = side_bar(at.left(), at.right(), y, scroll_x, max_x);
            layers
                .over
                .push(side_thumb(&bar, e.side_bar_hot(e.view.id, key)));
            wide = Some(Wide {
                key,
                left: at.left(),
                right: at.right(),
                top: at.top(),
                bottom,
                max_x,
                bar,
            });
        }
    }
    if let Some(why) = &d.error {
        let top = at.top() + px(d.picture_h());
        let strip = Bounds::from_corners(point(at.left(), top), at.bottom_right());
        layers.quads.push(fill(strip, pal().error_chip_bg));
        let shaped = shape_small(why, pal().error, window);
        let cut = (at.right() - px(COPY_PAD)).max(at.left());
        if left + shaped.width > cut {
            layers
                .over
                .push(cut_fade(cut, top, px(ERROR_H), pal().error_chip_bg));
        }
        layers.lines.push((
            point(left, top),
            px(ERROR_H),
            shaped,
            Some((at.left(), cut)),
        ));
    }
    wide
}

/// Draw block image `b` with its top left at `at`: its pixels, a
/// placeholder its size, or a chip. Returns the bounds of a blocked remote
/// image's placeholder, which loads it when clicked.
pub(super) fn block_image(
    e: &mut Editor,
    b: &crate::images::BlockImage,
    at: Point<Pixels>,
    window: &Window,
    layers: &mut Layers,
) -> Option<Bounds<Pixels>> {
    use crate::images::{label, Look, CHIP_H};
    let look = e.image_look(&b.src, true);
    let (col_w, scale) = e.view.metrics;
    let (w, h) = look.fit(col_w, scale);
    let r = Bounds::new(at, size(px(w), px(h)));
    // A chip's text in its own colour on `bg`, no wider than the column:
    // a longer text is cut off inside the chip and fades out there.
    let mut chip = |text: &str, color: Rgba, bg: Rgba| {
        let sl = shape_colored(text, color, window);
        let (r, cut) = chip_bounds(at, sl.width, px(col_w));
        layers
            .over
            .extend(cut.and_then(|cut| chip_fade(r, cut, bg)));
        layers.lines.push((
            point(at.x + px(CHIP_PAD), at.y),
            px(CHIP_H),
            sl,
            cut.map(|c| (at.x, c)),
        ));
        r
    };
    match look {
        Look::Pixels(image, _) => layers.images.push((r, image, None)),
        Look::Sized(_) | Look::Loading => layers.quads.push(fill(r, pal().code_block_bg)),
        Look::Failed(why) => {
            let r = chip(
                &format!("{} \u{2014} image {why}", label(b)),
                pal().error,
                pal().error_chip_bg,
            );
            layers.quads.push(quad(
                r,
                px(4.),
                pal().error_chip_bg,
                px(1.),
                pal().error,
                BorderStyle::Solid,
            ));
        }
        Look::Blocked => {
            let r = chip(
                &format!("{} \u{2014} Load remote images", label(b)),
                pal().link,
                pal().surface,
            );
            layers.quads.push(quad(
                r,
                px(4.),
                pal().surface,
                px(1.),
                pal().border,
                BorderStyle::Solid,
            ));
            return Some(r);
        }
    }
    None
}

/// Whether a tint drawn as `q` can be seen in `view`: it has an area, and
/// some of it is inside. Rows of a wrapped line below the view, or text
/// whose syntax is hidden, are on painted lines but show no tint, and must
/// not keep frames coming.
pub(super) fn tint_shows(q: &Bounds<Pixels>, view: &Bounds<Pixels>) -> bool {
    q.size.width > px(0.) && q.size.height > px(0.) && q.intersects(view)
}
