//! Renders the app icon (`assets/icon.svg`) into the Windows `.ico` and the
//! macOS `.icns` (PRD 4.8). Both containers hold PNG images only, which
//! Windows Vista and macOS 10.7 and later read at every size.
//!
//! The `.ico` artwork fills its canvas, as Windows icons do. The `.icns`
//! artwork fills the central 824 of 1024 pixels, Apple's icon grid, so the
//! icon sits at the same size as other apps' in the Dock and Finder.

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree};
use std::fmt;

/// Sizes in the `.ico`: the shell's small, medium and large icons at 100% to
/// 200% scaling, and the 256 px image the Explorer's large views scale down.
pub const ICO_SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

/// The `.icns` entries: each OSType with its pixel size. `ic11` to `ic14` and
/// `ic10` are the @2x images of the 16, 32, 128, 256 and 512 point icons.
pub const ICNS_ENTRIES: [(&OsType, u32); 10] = [
    (b"icp4", 16),
    (b"icp5", 32),
    (b"ic11", 32),
    (b"ic12", 64),
    (b"ic07", 128),
    (b"ic13", 256),
    (b"ic08", 256),
    (b"ic14", 512),
    (b"ic09", 512),
    (b"ic10", 1024),
];

/// The Microsoft Store (MSIX) package's images: file name and pixel size.
/// `AppxManifest.xml` names each without its `.scale-NNN` or `.targetsize-NNN`
/// suffix, and Windows picks the one that suits the display.
pub const MSIX_ASSETS: [(&str, u32); 7] = [
    ("Square44x44Logo.scale-100.png", 44),
    ("Square44x44Logo.scale-200.png", 88),
    ("Square44x44Logo.targetsize-256.png", 256),
    ("Square150x150Logo.scale-100.png", 150),
    ("Square150x150Logo.scale-200.png", 300),
    ("StoreLogo.scale-100.png", 50),
    ("StoreLogo.scale-200.png", 100),
];

/// An `.icns` entry's four-character type code, such as `ic10`.
pub type OsType = [u8; 4];

/// The part of the canvas a macOS icon's artwork fills (Apple's 824 of 1024).
pub const MACOS_BODY: f32 = 824.0 / 1024.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

fn err(message: impl Into<String>) -> Error {
    Error(message.into())
}

fn to_u32(n: usize) -> Result<u32, Error> {
    u32::try_from(n).map_err(|_| err("icon data is over 4 GB"))
}

/// A parsed, square SVG icon.
pub struct Icon {
    tree: Tree,
}

impl Icon {
    pub fn parse(svg: &[u8]) -> Result<Self, Error> {
        let tree = Tree::from_data(svg, &Options::default())
            .map_err(|e| err(format!("cannot parse the SVG: {e}")))?;
        let size = tree.size();
        if (size.width() - size.height()).abs() > f32::EPSILON {
            return Err(err(format!(
                "the icon must be square, not {}x{}",
                size.width(),
                size.height()
            )));
        }
        Ok(Self { tree })
    }

    /// Renders a `size` x `size` image whose artwork fills the central `body`
    /// fraction of it (1.0: edge to edge).
    pub fn render(&self, size: u32, body: f32) -> Result<Pixmap, Error> {
        let mut pixmap =
            Pixmap::new(size, size).ok_or_else(|| err(format!("bad icon size {size}")))?;
        let canvas = size as f32;
        let scale = canvas * body / self.tree.size().width();
        let offset = canvas * (1.0 - body) / 2.0;
        let transform = Transform::from_row(scale, 0.0, 0.0, scale, offset, offset);
        resvg::render(&self.tree, transform, &mut pixmap.as_mut());
        Ok(pixmap)
    }

    fn png(&self, size: u32, body: f32) -> Result<Vec<u8>, Error> {
        self.render(size, body)?
            .encode_png()
            .map_err(|e| err(format!("cannot encode a {size} px PNG: {e}")))
    }

    /// The Windows `.ico`: one PNG image per size in [`ICO_SIZES`].
    pub fn ico(&self) -> Result<Vec<u8>, Error> {
        let images = ICO_SIZES
            .iter()
            .map(|&size| Ok((size, self.png(size, 1.0)?)))
            .collect::<Result<Vec<_>, Error>>()?;
        // ICONDIR (6 bytes), one ICONDIRENTRY (16 bytes) per image, then the
        // images. All fields are little-endian.
        let count = u16::try_from(images.len()).map_err(|_| err("too many icon images"))?;
        let mut out = Vec::new();
        out.extend_from_slice(&0u16.to_le_bytes()); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // 1: icon
        out.extend_from_slice(&count.to_le_bytes());
        let mut offset = 6 + 16 * images.len();
        for (size, png) in &images {
            // A dimension of 256 is stored as 0.
            let dim = u8::try_from(*size).unwrap_or(0);
            out.extend_from_slice(&[dim, dim, 0, 0]); // width, height, palette, reserved
            out.extend_from_slice(&1u16.to_le_bytes()); // colour planes
            out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
            out.extend_from_slice(&to_u32(png.len())?.to_le_bytes());
            out.extend_from_slice(&to_u32(offset)?.to_le_bytes());
            offset += png.len();
        }
        for (_, png) in &images {
            out.extend_from_slice(png);
        }
        Ok(out)
    }

    /// The MSIX package's tile and logo images: a PNG per [`MSIX_ASSETS`] entry.
    pub fn msix_assets(&self) -> Result<Vec<(&'static str, Vec<u8>)>, Error> {
        MSIX_ASSETS
            .iter()
            .map(|&(name, size)| Ok((name, self.png(size, 1.0)?)))
            .collect()
    }

    /// The macOS `.icns`: one PNG image per entry in [`ICNS_ENTRIES`].
    pub fn icns(&self) -> Result<Vec<u8>, Error> {
        // A header ("icns", total length), then per image its OSType and
        // length (including those 8 bytes) and the PNG. Big-endian.
        let mut body = Vec::new();
        let mut rendered: Vec<(u32, Vec<u8>)> = Vec::new();
        for (kind, size) in ICNS_ENTRIES {
            let png = match rendered.iter().find(|(s, _)| *s == size) {
                Some((_, png)) => png.clone(),
                None => {
                    let png = self.png(size, MACOS_BODY)?;
                    rendered.push((size, png.clone()));
                    png
                }
            };
            body.extend_from_slice(kind);
            body.extend_from_slice(&to_u32(8 + png.len())?.to_be_bytes());
            body.extend_from_slice(&png);
        }
        let mut out = Vec::with_capacity(8 + body.len());
        out.extend_from_slice(b"icns");
        out.extend_from_slice(&to_u32(8 + body.len())?.to_be_bytes());
        out.extend_from_slice(&body);
        Ok(out)
    }
}

fn read<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N], Error> {
    bytes
        .get(at..at + N)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| err("the icon file is truncated"))
}

/// Reads an `.ico` back: each image's size and PNG data.
pub fn ico_images(bytes: &[u8]) -> Result<Vec<(u32, Vec<u8>)>, Error> {
    if read::<4>(bytes, 0)? != [0, 0, 1, 0] {
        return Err(err("not an .ico file"));
    }
    let count = u16::from_le_bytes(read(bytes, 4)?);
    (0..usize::from(count))
        .map(|i| {
            let entry = 6 + 16 * i;
            let [w, ..] = read::<1>(bytes, entry)?;
            let size = if w == 0 { 256 } else { u32::from(w) };
            let len = u32::from_le_bytes(read(bytes, entry + 8)?) as usize;
            let at = u32::from_le_bytes(read(bytes, entry + 12)?) as usize;
            let png = bytes
                .get(at..at.saturating_add(len))
                .ok_or_else(|| err("an .ico image runs past the end of the file"))?;
            Ok((size, png.to_vec()))
        })
        .collect()
}

/// Reads an `.icns` back: each entry's OSType and PNG data.
pub fn icns_images(bytes: &[u8]) -> Result<Vec<(OsType, Vec<u8>)>, Error> {
    if &read::<4>(bytes, 0)? != b"icns" {
        return Err(err("not an .icns file"));
    }
    let total = u32::from_be_bytes(read(bytes, 4)?) as usize;
    if total != bytes.len() {
        return Err(err("the .icns length does not match the file"));
    }
    let mut out = Vec::new();
    let mut at = 8;
    while at < total {
        let kind = read::<4>(bytes, at)?;
        let len = u32::from_be_bytes(read(bytes, at + 4)?) as usize;
        let png = bytes
            .get(at + 8..at.saturating_add(len))
            .filter(|_| len >= 8)
            .ok_or_else(|| err("an .icns entry runs past the end of the file"))?;
        out.push((kind, png.to_vec()));
        at += len;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SVG: &[u8] = include_bytes!("../../../assets/icon.svg");

    #[test]
    fn ico_round_trips() {
        let icon = Icon::parse(SVG).unwrap();
        let images = ico_images(&icon.ico().unwrap()).unwrap();
        let sizes: Vec<u32> = images.iter().map(|(s, _)| *s).collect();
        assert_eq!(sizes, ICO_SIZES);
        for (size, png) in images {
            let pixmap = Pixmap::decode_png(&png).unwrap();
            assert_eq!((pixmap.width(), pixmap.height()), (size, size));
        }
    }

    #[test]
    fn msix_assets_have_their_sizes() {
        let icon = Icon::parse(SVG).unwrap();
        let assets = icon.msix_assets().unwrap();
        assert_eq!(assets.len(), MSIX_ASSETS.len());
        for ((name, png), (want, size)) in assets.iter().zip(MSIX_ASSETS) {
            assert_eq!(*name, want);
            let pixmap = Pixmap::decode_png(png).unwrap();
            assert_eq!((pixmap.width(), pixmap.height()), (size, size));
        }
    }

    #[test]
    fn icns_round_trips() {
        let icon = Icon::parse(SVG).unwrap();
        let entries = icns_images(&icon.icns().unwrap()).unwrap();
        assert_eq!(entries.len(), ICNS_ENTRIES.len());
        for ((kind, png), (want_kind, size)) in entries.iter().zip(ICNS_ENTRIES) {
            assert_eq!(kind, want_kind);
            let pixmap = Pixmap::decode_png(png).unwrap();
            assert_eq!((pixmap.width(), pixmap.height()), (size, size));
        }
    }

    #[test]
    fn macos_artwork_leaves_the_grid_margin_clear() {
        let icon = Icon::parse(SVG).unwrap();
        let pixmap = icon.render(1024, MACOS_BODY).unwrap();
        // The corners and the margin are transparent; the centre is not.
        assert_eq!(pixmap.pixel(0, 0).unwrap().alpha(), 0);
        assert_eq!(pixmap.pixel(512, 90).unwrap().alpha(), 0);
        assert_eq!(pixmap.pixel(512, 512).unwrap().alpha(), 255);
        let full = icon.render(64, 1.0).unwrap();
        assert_eq!(full.pixel(32, 1).unwrap().alpha(), 255);
    }

    #[test]
    fn truncated_files_are_refused() {
        let icon = Icon::parse(SVG).unwrap();
        let ico = icon.ico().unwrap();
        assert!(ico_images(&ico[..ico.len() - 1]).is_err());
        let icns = icon.icns().unwrap();
        assert!(icns_images(&icns[..icns.len() - 1]).is_err());
        assert!(ico_images(b"").is_err());
        assert!(icns_images(b"icns").is_err());
    }

    #[test]
    fn non_square_svg_is_refused() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 32"/>"#;
        assert!(Icon::parse(svg).is_err());
    }
}
