//! Laid-out math to pixels: glyph outlines from KaTeX's fonts, rules and
//! paths, filled.

use crate::{Look, Math, Pixels, Rgb};
use ratex_font::{katex_ttf_glyph_char, FontId};
use ratex_types::color::Color;
use ratex_types::display_item::{DisplayItem, DisplayList};
use ratex_types::path_command::PathCommand;
use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, MetadataProvider};
use std::collections::HashMap;
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

/// The most pixels math is drawn with, and on a side; larger math is drawn
/// with fewer.
const MAX_PIXELS: f32 = 3.0 * 1024.0 * 1024.0;
const MAX_SIDE: f32 = 4096.0;
/// Room around the math, in ems, for glyphs that lean out of their boxes.
const PAD_EM: f32 = 0.15;
/// The fewest device pixels a logical pixel is drawn with.
const MIN_SCALE: f32 = 0.25;

pub(crate) fn color(Rgb(r, g, b): Rgb) -> Color {
    let c = |v: u8| f32::from(v) / 255.0;
    Color::rgb(c(r), c(g), c(b))
}

/// Draw `list`, laid out in ems, as `look` says.
pub(crate) fn raster(list: &DisplayList, look: &Look) -> Result<Math, String> {
    const TOO_LARGE: &str = "The math is too large to draw.";
    let fine = |v: f32| v.is_finite() && v > 0.0;
    if !(fine(look.size) && fine(look.scale) && look.room.0 > 0.0 && look.room.1 > 0.0) {
        return Err("The math has no room.".into());
    }
    let (w, up, down) = (list.width as f32, list.height as f32, list.depth as f32);
    let up = up.max(0.0);
    let down = down.max(0.0);
    let tall = up + down;
    if !(w.is_finite() && tall.is_finite()) {
        return Err(TOO_LARGE.into());
    }
    if w <= 0.0 || tall <= 0.0 {
        return Err("The math shows nothing.".into());
    }
    // An em in logical pixels, once it fits its room. Under a pixel, it is
    // past reading: its source is better.
    let em = look.size.min(look.room.0 / w).min(look.room.1 / tall);
    if em < 1.0 {
        return Err(TOO_LARGE.into());
    }
    let pad = (PAD_EM * em).ceil();
    let (box_w, box_h) = (w * em + 2.0 * pad, tall * em + 2.0 * pad);
    if box_w > 1e6 || box_h > 1e6 {
        return Err(TOO_LARGE.into());
    }
    // The baseline stays on a whole device pixel, so rules and the feet of
    // letters are as sharp as the text around them.
    let scale = look
        .scale
        .min((MAX_PIXELS / (box_w * box_h)).sqrt())
        .min(MAX_SIDE / box_w)
        .min(MAX_SIDE / box_h);
    // Fewer pixels than that and the picture is a smear, and its box, on
    // whole device pixels, strays from the math's.
    if scale < MIN_SCALE {
        return Err(TOO_LARGE.into());
    }
    let px = em * scale;
    let above = ((up * em + pad) * scale).ceil();
    let below = ((down * em + pad) * scale).ceil();
    let across = (box_w * scale).ceil();
    let mut map = Pixmap::new(across as u32, (above + below) as u32).ok_or(TOO_LARGE)?;
    let mut pen = Pen {
        map: &mut map,
        px,
        x: pad * scale,
        // The list's origin is its top left; its baseline is `up` below.
        y: above - list.height as f32 * px,
        faces: HashMap::new(),
    };
    for item in &list.items {
        pen.draw(item)?;
    }
    let (width, height) = (map.width(), map.height());
    let mut rgba = Vec::with_capacity(map.pixels().len() * 4);
    for p in map.pixels() {
        let c = p.demultiply();
        rgba.extend([c.red(), c.green(), c.blue(), c.alpha()]);
    }
    Ok(Math {
        width: w * em,
        // To the pixel grid, so the picture is shown at its own size.
        ascent: above / scale - pad,
        descent: below / scale - pad,
        pad,
        pixels: Pixels {
            width,
            height,
            rgba,
        },
    })
}

/// Fills shapes laid out in ems.
struct Pen<'a> {
    map: &'a mut Pixmap,
    /// Device pixels per em.
    px: f32,
    /// Where the layout's origin is.
    x: f32,
    y: f32,
    faces: HashMap<FontId, FontRef<'static>>,
}

fn paint(c: &Color) -> Paint<'static> {
    let c8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut p = Paint::default();
    p.set_color_rgba8(c8(c.r), c8(c.g), c8(c.b), c8(c.a));
    p.anti_alias = true;
    p
}

impl Pen<'_> {
    fn at(&self, x: f64, y: f64) -> (f32, f32) {
        (self.x + x as f32 * self.px, self.y + y as f32 * self.px)
    }

    fn draw(&mut self, item: &DisplayItem) -> Result<(), String> {
        match item {
            DisplayItem::GlyphPath {
                x,
                y,
                scale,
                font,
                char_code,
                color,
            } => {
                let font = FontId::parse(font).unwrap_or(FontId::MainRegular);
                let at = self.at(*x, *y);
                self.glyph(font, *char_code, at, self.px * *scale as f32, color)
            }
            DisplayItem::Line {
                x,
                y,
                width,
                thickness,
                color,
                dashed,
            } => {
                let (x, y) = self.at(*x, *y);
                let (w, t) = (*width as f32 * self.px, *thickness as f32 * self.px);
                self.rule((x, y), w, t, *dashed, color);
                Ok(())
            }
            DisplayItem::Rect {
                x,
                y,
                width,
                height,
                color,
            } => {
                let (x, y) = self.at(*x, *y);
                let (w, h) = (*width as f32 * self.px, *height as f32 * self.px);
                self.rect(Rect::from_xywh(x, y, w, h), color);
                Ok(())
            }
            DisplayItem::Path {
                x,
                y,
                commands,
                fill,
                color,
            } => {
                let at = self.at(*x, *y);
                self.path(at, commands, *fill, color);
                Ok(())
            }
        }
    }

    fn rect(&mut self, r: Option<Rect>, color: &Color) {
        if let Some(r) = r {
            let path = PathBuilder::from_rect(r);
            let (fill, id) = (FillRule::Winding, Transform::identity());
            self.map.fill_path(&path, &paint(color), fill, id, None);
        }
    }

    /// A horizontal rule `t` thick with its middle at `y`, on whole pixels.
    fn rule(&mut self, (x, y): (f32, f32), w: f32, t: f32, dashed: bool, color: &Color) {
        if !(x.is_finite() && y.is_finite() && w.is_finite() && t.is_finite()) {
            return;
        }
        let t = t.round().max(1.0);
        let top = (y - t / 2.0).round();
        if !dashed {
            return self.rect(Rect::from_xywh(x, top, w, t), color);
        }
        let (dash, step) = (4.0 * t, 8.0 * t);
        // No more dashes than there are pixels to show them in, on either
        // side.
        let end = (x + w).min(self.map.width() as f32);
        let mut at = x;
        if at < -dash {
            at += ((-dash - at) / step).ceil() * step;
        }
        while at < end {
            self.rect(Rect::from_xywh(at, top, dash.min(end - at), t), color);
            let next = at + step;
            if next <= at {
                break;
            }
            at = next;
        }
    }

    fn face(&mut self, font: FontId) -> Option<&FontRef<'static>> {
        if let std::collections::hash_map::Entry::Vacant(v) = self.faces.entry(font) {
            v.insert(face(font)?);
        }
        self.faces.get(&font)
    }

    /// The character `code` of `font`, an em being `em` pixels.
    fn glyph(
        &mut self,
        font: FontId,
        code: u32,
        (x, y): (f32, f32),
        em: f32,
        color: &Color,
    ) -> Result<(), String> {
        let ch = katex_ttf_glyph_char(font, code);
        let mut path = None;
        for f in [font, FontId::MainRegular] {
            let Some(face) = self.face(f) else { continue };
            let Some(id) = face.charmap().map(ch) else {
                continue;
            };
            // Font units, scaled below: no hinting, no rounding.
            let (size, plain) = (Size::unscaled(), LocationRef::default());
            let k = em / f32::from(face.metrics(size, plain).units_per_em);
            let mut o = Outline {
                path: PathBuilder::new(),
                at: |gx, gy| (x + gx * k, y - gy * k),
            };
            let unreadable = |_| "The math fonts could not be read.".to_owned();
            if let Some(glyph) = face.outline_glyphs().get(id) {
                let settings = DrawSettings::unhinted(size, plain);
                glyph.draw(settings, &mut o).map_err(unreadable)?;
            }
            // Empty for a space: nothing to draw.
            path = Some(o.path.finish());
            break;
        }
        match path {
            Some(Some(path)) => {
                let (fill, id) = (FillRule::Winding, Transform::identity());
                self.map.fill_path(&path, &paint(color), fill, id, None);
                Ok(())
            }
            Some(None) => Ok(()),
            None if ch.is_whitespace() || ch.is_control() => Ok(()),
            // Better its source than a gap nobody notices.
            None => Err(format!("The math fonts have no \u{201c}{ch}\u{201d}.")),
        }
    }

    fn path(&mut self, (x, y): (f32, f32), commands: &[PathCommand], fill: bool, color: &Color) {
        let paint = paint(color);
        let id = Transform::identity();
        if !fill {
            if let Some(p) = outline(commands, (x, y), self.px) {
                let stroke = Stroke {
                    width: (0.04 * self.px).max(1.0),
                    ..Stroke::default()
                };
                self.map.stroke_path(&p, &paint, &stroke, id, None);
            }
            return;
        }
        // Each subpath by itself: the pieces of a stretched arrow overlap,
        // and may be wound in opposite directions.
        let starts = commands
            .iter()
            .enumerate()
            .filter(|(i, c)| *i > 0 && matches!(c, PathCommand::MoveTo { .. }))
            .map(|(i, _)| i)
            .chain([commands.len()]);
        let mut from = 0;
        for to in starts {
            let piece = commands.get(from..to).unwrap_or_default();
            if let Some(p) = outline(piece, (x, y), self.px) {
                self.map.fill_path(&p, &paint, FillRule::EvenOdd, id, None);
            }
            from = to;
        }
    }
}

/// `commands`, in ems from `(x, y)`, as a path in pixels.
fn outline(commands: &[PathCommand], (x, y): (f32, f32), px: f32) -> Option<tiny_skia::Path> {
    let at = |cx: f64, cy: f64| (x + cx as f32 * px, y + cy as f32 * px);
    let mut b = PathBuilder::new();
    for c in commands {
        match *c {
            PathCommand::MoveTo { x, y } => {
                let p = at(x, y);
                b.move_to(p.0, p.1);
            }
            PathCommand::LineTo { x, y } => {
                let p = at(x, y);
                b.line_to(p.0, p.1);
            }
            PathCommand::CubicTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                let (p1, p2, p) = (at(x1, y1), at(x2, y2), at(x, y));
                b.cubic_to(p1.0, p1.1, p2.0, p2.1, p.0, p.1);
            }
            PathCommand::QuadTo { x1, y1, x, y } => {
                let (p1, p) = (at(x1, y1), at(x, y));
                b.quad_to(p1.0, p1.1, p.0, p.1);
            }
            PathCommand::Close => b.close(),
        }
    }
    b.finish()
}

/// KaTeX's file for `font`; None for the system's fonts, which are not used.
fn face(font: FontId) -> Option<FontRef<'static>> {
    let bytes = match ratex_katex_fonts::ttf_bytes(&format!("KaTeX_{}.ttf", font.as_str()))? {
        std::borrow::Cow::Borrowed(b) => b,
        std::borrow::Cow::Owned(_) => return None,
    };
    FontRef::new(bytes).ok()
}

/// A glyph's outline, in font units with y up, as a path in pixels.
struct Outline<F> {
    path: PathBuilder,
    at: F,
}

impl<F: Fn(f32, f32) -> (f32, f32)> OutlinePen for Outline<F> {
    fn move_to(&mut self, x: f32, y: f32) {
        let p = (self.at)(x, y);
        self.path.move_to(p.0, p.1);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = (self.at)(x, y);
        self.path.line_to(p.0, p.1);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (p1, p) = ((self.at)(x1, y1), (self.at)(x, y));
        self.path.quad_to(p1.0, p1.1, p.0, p.1);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (p1, p2, p) = ((self.at)(x1, y1), (self.at)(x2, y2), (self.at)(x, y));
        self.path.cubic_to(p1.0, p1.1, p2.0, p2.1, p.0, p.1);
    }
    fn close(&mut self) {
        self.path.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Neon: a dashed rule far to the left never ended.
    #[test]
    fn a_dashed_rule_far_off_the_left_ends() {
        let mut map = Pixmap::new(40, 10).unwrap();
        let mut pen = Pen {
            map: &mut map,
            px: 10.0,
            x: 0.0,
            y: 0.0,
            faces: HashMap::new(),
        };
        let black = Color::rgb(0.0, 0.0, 0.0);
        for x in [-1e9, -1e12, -50.0, f32::NEG_INFINITY] {
            pen.rule((x, 5.0), 1e12, 1.0, true, &black);
        }
        // Dashes from a far start keep their places: 4 on, 4 off.
        pen.rule((-800.0, 5.0), 900.0, 1.0, true, &black);
        let on = |x: u32| map.pixel(x, 5).is_some_and(|p| p.alpha() > 0);
        assert!(on(0) && on(3) && on(8));
    }
}
