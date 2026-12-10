//! The committed icons in packaging/icons match assets/icon.svg: after
//! changing the SVG, run scripts/make-icons and commit the result.
//!
//! Pixels are compared with a small tolerance, not bytes: tiny-skia's SIMD
//! paths differ by a unit or two between x86_64 and aarch64.

use markaround_icons::{
    icns_images, ico_images, Icon, OsType, ICNS_ENTRIES, ICO_SIZES, MACOS_BODY, MSIX_ASSETS,
};
use resvg::tiny_skia::Pixmap;

const SVG: &[u8] = include_bytes!("../../../assets/icon.svg");
const ICO: &[u8] = include_bytes!("../../../packaging/icons/markaround.ico");
const ICNS: &[u8] = include_bytes!("../../../packaging/icons/markaround.icns");
const TOLERANCE: u8 = 4;

fn assert_close(what: &str, committed: &[u8], fresh: &Pixmap) {
    let Ok(committed) = Pixmap::decode_png(committed) else {
        panic!("{what}: not a PNG; run scripts/make-icons");
    };
    assert_eq!(
        (committed.width(), committed.height()),
        (fresh.width(), fresh.height()),
        "{what}: size differs; run scripts/make-icons"
    );
    let worst = committed
        .data()
        .iter()
        .zip(fresh.data())
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    assert!(
        worst <= TOLERANCE,
        "{what}: pixels differ by up to {worst} from assets/icon.svg; run scripts/make-icons"
    );
}

#[test]
fn committed_ico_matches_the_svg() {
    let icon = Icon::parse(SVG).unwrap();
    let images = ico_images(ICO).unwrap();
    let sizes: Vec<u32> = images.iter().map(|(s, _)| *s).collect();
    assert_eq!(sizes, ICO_SIZES, "run scripts/make-icons");
    for (size, png) in images {
        assert_close(
            &format!("markaround.ico {size} px"),
            &png,
            &icon.render(size, 1.0).unwrap(),
        );
    }
}

#[test]
fn committed_icns_matches_the_svg() {
    let icon = Icon::parse(SVG).unwrap();
    let entries = icns_images(ICNS).unwrap();
    let kinds: Vec<OsType> = entries.iter().map(|(k, _)| *k).collect();
    let want: Vec<OsType> = ICNS_ENTRIES.iter().map(|(k, _)| **k).collect();
    assert_eq!(kinds, want, "run scripts/make-icons");
    for ((kind, png), (_, size)) in entries.iter().zip(ICNS_ENTRIES) {
        assert_close(
            &format!("markaround.icns {}", String::from_utf8_lossy(kind)),
            png,
            &icon.render(size, MACOS_BODY).unwrap(),
        );
    }
}

#[test]
fn committed_msix_assets_match_the_svg() {
    let icon = Icon::parse(SVG).unwrap();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packaging/windows/msix/Assets");
    let mut found: Vec<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}; run scripts/make-icons", dir.display()))
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();
    let mut want: Vec<String> = MSIX_ASSETS.iter().map(|(n, _)| (*n).to_owned()).collect();
    want.sort();
    assert_eq!(
        found, want,
        "stale or missing files; run scripts/make-icons"
    );
    for (name, size) in MSIX_ASSETS {
        let png = std::fs::read(dir.join(name))
            .unwrap_or_else(|e| panic!("{name}: {e}; run scripts/make-icons"));
        assert_close(name, &png, &icon.render(size, 1.0).unwrap());
    }
}

#[test]
fn committed_site_icons_match_the_svg() {
    use markaround_icons::{FAVICON_ICO_SIZES, SITE_PNGS};
    let icon = Icon::parse(SVG).unwrap();
    let site = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site");
    let read = |name: &str| {
        std::fs::read(site.join(name))
            .unwrap_or_else(|e| panic!("site/{name}: {e}; run scripts/make-icons"))
    };
    assert_eq!(
        read("favicon.svg"),
        SVG,
        "site/favicon.svg: run scripts/make-icons"
    );
    let images = ico_images(&read("favicon.ico")).unwrap();
    let sizes: Vec<u32> = images.iter().map(|(s, _)| *s).collect();
    assert_eq!(sizes, FAVICON_ICO_SIZES, "run scripts/make-icons");
    for (size, png) in images {
        assert_close(
            &format!("site/favicon.ico {size} px"),
            &png,
            &icon.render(size, 1.0).unwrap(),
        );
    }
    for (name, size) in SITE_PNGS {
        let fresh = if name == "apple-touch-icon.png" {
            icon.render_opaque(size).unwrap()
        } else {
            icon.render(size, 1.0).unwrap()
        };
        assert_close(&format!("site/{name}"), &read(name), &fresh);
    }
}
