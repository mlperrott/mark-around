//! Draws math (ADR-0006): the TeX between a `$…$`'s or `$$…$$`'s dollars
//! becomes pixels ([`draw`]), laid out as KaTeX lays it out, in KaTeX's
//! fonts. No GPUI here; the app decides when, and shows the result.
//!
//! The source is whatever a Document holds, and the layout engine is not
//! promised to be panic-free. So drawing runs on a thread of its own with a
//! deep stack and a time limit, and a panic there is an error like any other
//! ([`contained`] tells the app's panic hook to let it be).

mod contain;
mod raster;

pub use contain::contained;

use ratex_layout::{layout, to_display_list, validate_layout, LayoutOptions};
use ratex_types::math_style::MathStyle;
use std::time::Duration;

/// Longer sources are not drawn.
pub const MAX_SOURCE: usize = 16 * 1024;
/// Drawing that takes longer than this is given up.
const TIME: Duration = Duration::from_secs(if cfg!(debug_assertions) { 20 } else { 3 });

/// An opaque colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// How math is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// On lines of its own (`$$…$$`), not within a line of text.
    pub display: bool,
    /// The height of an em, in logical pixels.
    pub size: f32,
    /// The most room it has: wider or taller math is drawn smaller.
    pub room: (f32, f32),
    /// Device pixels per logical pixel.
    pub scale: f32,
    /// Its colour, where the source sets none.
    pub color: Rgb,
}

/// Drawn math. Lengths are in logical pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Math {
    pub width: f32,
    /// Its height above the baseline, and its depth below it.
    pub ascent: f32,
    pub descent: f32,
    /// How far its pixels reach past that box on every side: a glyph may
    /// lean out of its own.
    pub pad: f32,
    pub pixels: Pixels,
}

/// Straight-alpha RGBA pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Math being drawn.
pub struct Drawing(contain::Work<Result<Math, String>>);

/// Start drawing `source`, the TeX without its dollars. None while as
/// much math is being drawn as may be at once: try again later.
pub fn start(source: &str, look: Look) -> Option<Drawing> {
    let source = source.to_string();
    contain::start(TIME, move || draw(&source, &look)).map(Drawing)
}

impl Drawing {
    /// The math, or why it can't be drawn (one line for the user), waiting
    /// for `wait` at most. None: it is still being drawn.
    pub fn wait(&self, wait: Duration) -> Option<Result<Math, String>> {
        let done = self.0.wait(wait)?;
        Some(done.unwrap_or_else(|why| Err(why.into())))
    }
}

fn draw(source: &str, look: &Look) -> Result<Math, String> {
    if source.len() > MAX_SOURCE {
        return Err("The math is too long to draw.".into());
    }
    if source.trim().is_empty() {
        return Err("The math is empty.".into());
    }
    let nodes = ratex_parser::parse(source).map_err(|e| line(&e.message))?;
    let options = LayoutOptions {
        style: if look.display {
            MathStyle::Display
        } else {
            MathStyle::Text
        },
        color: raster::color(look.color),
        ..LayoutOptions::default()
    };
    let laid_out = layout(&nodes, &options);
    validate_layout(&laid_out).map_err(|_| "The math is too large to draw.")?;
    raster::raster(&to_display_list(&laid_out), look)
}

/// `why` as one line, of a length a strip under the source can hold.
fn line(why: &str) -> String {
    let mut line: String = why.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(first) = line.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    if line.chars().count() > 300 {
        line = line.chars().take(299).chain(['…']).collect();
    }
    line
}

#[cfg(test)]
mod tests;
