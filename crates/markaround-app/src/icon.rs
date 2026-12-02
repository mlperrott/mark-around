//! The app icon (PRD 4.8): the Bouncy Hash Critter, embedded in the binary
//! and rasterized once for the window icon.
//!
//! GPUI takes a window icon only on X11 (`WindowOptions::icon`). macOS takes
//! the Dock icon from the app bundle and Windows from the executable's icon
//! resource; both come with the `.icns`/`.ico` pipeline (PRD 6, v1.0).

use std::sync::{Arc, OnceLock};

/// The master SVG.
pub(crate) const ICON_SVG: &[u8] = include_bytes!("../../../assets/icon.svg");

/// Window-icon size in pixels. Window managers scale it for the taskbar
/// and switcher.
const ICON_PX: u32 = 128;

/// The icon as an RGBA image, rendered on first use. `None` if it cannot
/// be rendered, which only costs the window its icon.
pub(crate) fn window_icon() -> Option<Arc<image::RgbaImage>> {
    static ICON: OnceLock<Option<Arc<image::RgbaImage>>> = OnceLock::new();
    ICON.get_or_init(|| render(ICON_SVG, ICON_PX).map(Arc::new))
        .clone()
}

/// Rasterize `svg` to a `px` × `px` straight-alpha RGBA image.
fn render(svg: &[u8], px: u32) -> Option<image::RgbaImage> {
    let tree = resvg::usvg::Tree::from_data(svg, &resvg::usvg::Options::default()).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(px, px)?;
    let size = tree.size();
    let scale = resvg::tiny_skia::Transform::from_scale(
        px as f32 / size.width(),
        px as f32 / size.height(),
    );
    resvg::render(&tree, scale, &mut pixmap.as_mut());
    // tiny-skia stores premultiplied alpha; the X11 icon wants straight.
    let rgba = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    image::RgbaImage::from_raw(px, px, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_renders_at_window_and_favicon_sizes() {
        let big = window_icon().unwrap();
        assert_eq!(big.dimensions(), (ICON_PX, ICON_PX));
        // Rounded corners are transparent; the middle of the Critter's top
        // stroke (y 19.5 of 64, turned 8 degrees) is white on the tile.
        assert_eq!(big.get_pixel(0, 0).0[3], 0);
        let mid = big.get_pixel(ICON_PX * 30 / 64, ICON_PX * 20 / 64).0;
        assert_eq!(mid, [255, 255, 255, 255]);
        // Legible at 16 px (PRD 4.8): the strokes still show as light pixels.
        let small = render(ICON_SVG, 16).unwrap();
        let light = small
            .pixels()
            .filter(|p| p.0[0] > 200 && p.0[3] > 200)
            .count();
        assert!(light > 20, "only {light} stroke pixels at 16 px");
    }

    #[test]
    fn the_monochrome_variant_renders() {
        let mono = include_bytes!("../../../assets/icon-mono.svg");
        let img = render(mono, 32).unwrap();
        assert!(img.pixels().any(|p| p.0[3] == 255));
        assert_eq!(img.get_pixel(0, 0).0[3], 0, "no background");
    }
}
