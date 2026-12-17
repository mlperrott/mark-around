//! The shapes under and over the text: fades, chips, images, Diagrams, and
//! table and block backgrounds.

use super::*;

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

/// Draw what is under a Diagram's line, as `d` says: its picture and why
/// its source can't be drawn, in `at`, the block's background there. The
/// block's text starts at `left`. `tint` covers a picture that holds a match
/// or is selected.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_diagram(
    e: &mut Editor,
    d: &crate::diagrams::DiagramLook,
    at: Bounds<Pixels>,
    left: Pixels,
    tint: Option<Hsla>,
    window: &Window,
    quads: &mut Vec<PaintQuad>,
    lines: &mut Vec<TextRow>,
    over: &mut Vec<PaintQuad>,
    images: &mut Vec<(Bounds<Pixels>, std::sync::Arc<RenderImage>)>,
) {
    use crate::diagrams::{ERROR_H, PAD};
    if d.picture.is_some() {
        let (w, h) = d.size;
        let place = Bounds::new(
            point(left + px(d.x), at.top() + px(PAD)),
            size(px(w), px(h)),
        );
        images.extend(e.diagram_pixels(d).map(|image| (place, image)));
        if d.stale {
            let veil: Hsla = pal().code_block_bg.into();
            over.push(fill(place, veil.opacity(STALE_ALPHA)));
        }
        over.extend(tint.map(|t| fill(place, t)));
    }
    if let Some(why) = &d.error {
        let top = at.top() + px(d.picture_h());
        let strip = Bounds::from_corners(point(at.left(), top), at.bottom_right());
        quads.push(fill(strip, pal().error_chip_bg));
        let shaped = shape_small(why, pal().error, window);
        let cut = (at.right() - px(COPY_PAD)).max(at.left());
        if left + shaped.width > cut {
            over.push(cut_fade(cut, top, px(ERROR_H), pal().error_chip_bg));
        }
        lines.push((
            point(left, top),
            px(ERROR_H),
            shaped,
            Some((at.left(), cut)),
        ));
    }
}

/// Draw block image `b` with its top left at `at`: its pixels, a
/// placeholder its size, or a chip. Returns the bounds of a blocked remote
/// image's placeholder, which loads it when clicked.
#[allow(clippy::too_many_arguments)]
pub(super) fn block_image(
    e: &mut Editor,
    b: &crate::images::BlockImage,
    at: Point<Pixels>,
    window: &Window,
    quads: &mut Vec<PaintQuad>,
    lines: &mut Vec<TextRow>,
    over: &mut Vec<PaintQuad>,
    images: &mut Vec<(Bounds<Pixels>, std::sync::Arc<RenderImage>)>,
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
        over.extend(cut.and_then(|cut| chip_fade(r, cut, bg)));
        lines.push((
            point(at.x + px(CHIP_PAD), at.y),
            px(CHIP_H),
            sl,
            cut.map(|c| (at.x, c)),
        ));
        r
    };
    match look {
        Look::Pixels(image, _) => images.push((r, image)),
        Look::Sized(_) | Look::Loading => quads.push(fill(r, pal().code_block_bg)),
        Look::Failed(why) => {
            let r = chip(
                &format!("{} \u{2014} image {why}", label(b)),
                pal().error,
                pal().error_chip_bg,
            );
            quads.push(quad(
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
                &format!("Remote image: {} \u{2014} Load remote images", label(b)),
                pal().link,
                pal().surface,
            );
            quads.push(quad(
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

/// `text` in one colour, in the prose font, at the size of a code block's
/// language badge and copy button.
pub(super) fn shape_small(text: &str, color: Rgba, window: &Window) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: font(prose_family(window)),
        color: color.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text.to_string().into(), px(FONT_SIZE - 2.0), &[run], None)
}

/// `text` in one colour, in the prose font, at chip size.
fn shape_colored(text: &str, color: Rgba, window: &Window) -> ShapedLine {
    let run = TextRun {
        len: text.len(),
        font: font(prose_family(window)),
        color: color.into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text.to_string().into(), px(FONT_SIZE - 1.0), &[run], None)
}

/// The grid of one table row whose top is at `top`, from `left` to `right`:
/// stripes, borders and the header rule. Its `cells` are placed from `left`.
#[allow(clippy::too_many_arguments)]
pub(super) fn table_quads(
    t: &TableRow,
    cells: &[PaintedCell],
    left: Pixels,
    right: Pixels,
    top: Pixels,
    h: Pixels,
    under: &mut Vec<PaintQuad>,
    quads: &mut Vec<PaintQuad>,
) {
    let row = |y0: Pixels, y1: Pixels, color: Rgba| {
        fill(
            Bounds::from_corners(point(left, y0), point(right, y1)),
            color,
        )
    };
    if t.kind == RowKind::Delimiter {
        quads.push(row(top, top + h, pal().table_grid));
        return;
    }
    let striped = match t.kind {
        RowKind::Body(i) => i % 2 == 1,
        _ => true,
    };
    if striped {
        under.push(row(top, top + h, pal().table_stripe));
    }
    if t.kind == RowKind::Header {
        quads.push(row(top, top + px(1.), pal().table_grid));
    } else {
        quads.push(row(top + h - px(1.), top + h, pal().table_grid));
    }
    let mut rule = |x: Pixels| {
        quads.push(fill(
            Bounds::new(point(left + x, top), size(px(1.), h)),
            pal().table_grid,
        ))
    };
    for c in cells {
        rule(c.x);
    }
    if let Some(c) = cells.last() {
        rule(c.x + c.w - px(1.));
    }
}

/// Quote bars, a rule, and task checkboxes for one line whose text is drawn
/// at `origin`, `h` tall in rows `row_h` tall; the text column runs from
/// `left` to `right`.
#[allow(clippy::too_many_arguments)]
pub(super) fn block_quads(
    view: &LineView,
    rows: &Rows,
    left: Pixels,
    right: Pixels,
    origin: Point<Pixels>,
    h: Pixels,
    row_h: Pixels,
    quads: &mut Vec<PaintQuad>,
    checks: &mut Vec<Path>,
) {
    for (i, kind) in view.quotes.iter().enumerate() {
        let x = left + px(QUOTE_STEP * i as f32);
        quads.push(fill(
            Bounds::new(point(x, origin.y), size(px(QUOTE_BAR_W), h)),
            kind.map_or(pal().quote_bar, alert_color),
        ));
    }
    if view.rule && right > origin.x {
        let y = origin.y + h / 2. - px(1.);
        quads.push(fill(
            Bounds::from_corners(point(origin.x, y), point(right, y + px(2.))),
            pal().rule,
        ));
    }
    for t in &view.tasks {
        let ((r, x0), (_, x1)) = (rows.position(t.disp.start), rows.position(t.disp.end));
        let side = px(CHECKBOX);
        let y = origin.y + row_h * r as f32;
        let at = point(origin.x + (x0 + x1 - side) / 2., y + (row_h - side) / 2.);
        let b = Bounds::new(at, size(side, side));
        quads.push(if t.checked {
            quad(
                b,
                px(3.),
                pal().link,
                px(0.),
                pal().link,
                BorderStyle::Solid,
            )
        } else {
            quad(
                b,
                px(3.),
                pal().background,
                px(1.),
                pal().checkbox_border,
                BorderStyle::Solid,
            )
        });
        if t.checked {
            let mut p = PathBuilder::stroke(px(1.8));
            let s = f32::from(side);
            let pt = |fx: f32, fy: f32| point(at.x + px(s * fx), at.y + px(s * fy));
            p.move_to(pt(0.25, 0.52));
            p.line_to(pt(0.43, 0.70));
            p.line_to(pt(0.76, 0.32));
            if let Ok(path) = p.build() {
                checks.push(path);
            }
        }
    }
}

/// The lines painted at `scroll_y` in a view `view_h` tall: `first..last`.
/// Whether a tint drawn as `q` can be seen in `view`: it has an area, and
/// some of it is inside. Rows of a wrapped line below the view, or text
/// whose syntax is hidden, are on painted lines but show no tint, and must
/// not keep frames coming.
pub(super) fn tint_shows(q: &Bounds<Pixels>, view: &Bounds<Pixels>) -> bool {
    q.size.width > px(0.) && q.size.height > px(0.) && q.intersects(view)
}
