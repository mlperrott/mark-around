//! Tests of dropped and pasted images.

use super::{
    absolute_dest, alt_text, is_image, link_dest, place, publish, Placed, Plan, Spot, Written,
};
use crate::test_support::editor;
use crate::Editor;
use gpui_kit::{Task, TestAppContext, WindowHandle};

use std::fs;
use std::path::{Path, PathBuf};

#[test]
fn images_are_the_formats_the_canvas_draws() {
    for p in ["a.png", "b.JPG", "c.jpeg", "d.gif", "e.webp", "f.Svg"] {
        assert!(is_image(Path::new(p)), "{p}");
    }
    for p in ["a.bmp", "b.md", "c", "png", "d.png.txt"] {
        assert!(!is_image(Path::new(p)), "{p}");
    }
}

#[test]
fn alt_text_is_the_name_escaped() {
    assert_eq!(alt_text(Path::new("/x/My photo.png")), "My photo");
    assert_eq!(
        alt_text(Path::new("a[1]*b`c<d>e!.png")),
        "a\\[1\\]\\*b\\`c\\<d>e!"
    );
    // `\` is a path separator on Windows, so only Unix has it in a name.
    #[cfg(unix)]
    assert_eq!(alt_text(Path::new("a\\e.png")), "a\\\\e");
    assert_eq!(alt_text(Path::new("two\nlines.png")), "two lines");
    assert_eq!(alt_text(Path::new("a&copy;b.png")), "a\\&copy;b");
    assert_eq!(alt_text(Path::new("x.tar.gz")), "x.tar");
}

#[cfg(unix)]
#[test]
fn links_are_relative_when_they_share_a_folder() {
    let doc = Path::new("/home/u/notes");
    let l = |t: &str| link_dest(Path::new(t), doc).unwrap();
    assert_eq!(l("/home/u/notes/assets/a.png"), "assets/a.png");
    assert_eq!(l("/home/u/notes/a.png"), "a.png");
    assert_eq!(l("/home/u/pics/a.png"), "../pics/a.png");
    assert_eq!(l("/home/v/a.png"), "../../v/a.png");
    // Only the root in common: absolute.
    assert_eq!(l("/tmp/a.png"), "/tmp/a.png");
    assert_eq!(
        l("/home/u/notes/my pic (1)#?%:<>.png"),
        "my%20pic%20%281%29%23%3F%25%3A%3C%3E.png"
    );
    assert_eq!(l("/home/u/notes/café.png"), "café.png");
    assert_eq!(l("/home/u/notes/a&copy;b.png"), "a%26copy;b.png");
    // Not a drive-relative path once decoded.
    assert_eq!(l("/home/u/notes/a:b.png"), "./a%3Ab.png");
    assert_eq!(l("/home/u/notes/ab:c.png"), "ab%3Ac.png");
}

#[cfg(unix)]
#[test]
fn a_non_utf8_name_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::OsStr::from_bytes(b"\xff.png");
    let t = Path::new("/home/u").join(name);
    assert!(link_dest(&t, Path::new("/home/u")).is_err());
    assert!(absolute_dest(&t).is_err());
    assert!(absolute_dest(Path::new("/a\\b.png")).is_err());
}

#[cfg(windows)]
#[test]
fn windows_drives_and_shares() {
    let l = |t: &str, d: &str| link_dest(Path::new(t), Path::new(d));
    assert_eq!(l(r"\\?\C:\a\b.png", r"\\?\C:\a\doc").unwrap(), "../b.png");
    assert_eq!(l(r"\\?\D:\b.png", r"\\?\C:\a").unwrap(), "D:/b.png");
    assert_eq!(l(r"C:\x y\b.png", r"D:\a").unwrap(), "C:/x%20y/b.png");
    assert!(absolute_dest(Path::new(r"\\server\share\b.png")).is_err());
}

/// Every link written reads back, through the canvas's own resolver,
/// as the file it was made for.
#[cfg(unix)]
#[test]
fn links_resolve_back_to_their_file() {
    let doc = Path::new("/n/sub/doc.md");
    for t in [
        "/n/sub/a.png",
        "/n/sub/x/my pic (1).png",
        "/n/b%20c#d?.png",
        "/n/sub/a:b.png",
        "/elsewhere/ü ö.svg",
        "/n/sub/<x>y.png",
        // Entity and character references are decoded in a link
        // destination: these would name `a©b.png` and `a#b.png`.
        "/n/sub/a&copy;b.png",
        "/n/sub/a&#35;b.png",
        "/n/sub/a&amp;b&.png",
    ] {
        let dest = link_dest(Path::new(t), Path::new("/n/sub")).unwrap();
        let md = Placed {
            alt: "a".into(),
            dest: dest.clone(),
            written: None,
        }
        .markdown();
        // The destination pulldown-cmark reads back from the link.
        let parsed = pulldown_cmark::Parser::new(&md)
            .find_map(|ev| match ev {
                pulldown_cmark::Event::Start(pulldown_cmark::Tag::Image { dest_url, .. }) => {
                    Some(dest_url.to_string())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{md} is no image"));
        assert_eq!(
            crate::images::resolve(&parsed, Some(doc)),
            crate::images::ImageSource::Local(PathBuf::from(t)),
            "{md}"
        );
    }
}

#[test]
fn the_plan_follows_the_setting() {
    let doc = Path::new("/n/doc.md");
    let p = Plan::new(Some(doc), None, None);
    assert_eq!(p.attachments, Some(PathBuf::from("/n/assets")));
    let p = Plan::new(Some(doc), None, Some(" img/drops "));
    assert_eq!(p.attachments, Some(PathBuf::from("/n/img/drops")));
    assert_eq!(Plan::new(Some(doc), None, Some("")).attachments, None);
    #[cfg(unix)]
    assert_eq!(
        Plan::new(Some(doc), None, Some("/abs")).attachments,
        Some(PathBuf::from("/abs"))
    );
    let untitled = Plan::new(None, None, None);
    assert_eq!((untitled.doc_dir, untitled.attachments), (None, None));
}

fn canon(p: &Path) -> PathBuf {
    fs::canonicalize(p).unwrap()
}

fn pasted(format: gpui_kit::ImageFormat, bytes: Vec<u8>) -> gpui_kit::Image {
    gpui_kit::Image::from_bytes(format, bytes)
}

/// A 2x2 image in `format`, as the image crate writes it.
fn encoded(format: image::ImageFormat) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        2,
        2,
        image::Rgba([10, 20, 30, 255]),
    ))
    .write_to(&mut out, format)
    .unwrap();
    out.into_inner()
}

fn listing_of(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .map(|d| {
            d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[test]
fn pasted_images_are_written_as_they_are_and_never_overwrite() {
    use super::place_bytes;
    use gpui_kit::ImageFormat;
    let notes = tempfile::tempdir().unwrap();
    let doc = notes.path().join("doc.md");
    let plan = Plan::new(Some(&doc), None, None);
    let png = crate::images::tests_png(2, 2);
    let p = place_bytes(
        &pasted(ImageFormat::Png, png.clone()),
        "20261213-101500",
        &plan,
    );
    let first = notes.path().join("assets/pasted-20261213-101500.png");
    assert_eq!(
        p.unwrap(),
        Placed {
            alt: String::new(),
            dest: "assets/pasted-20261213-101500.png".into(),
            written: Some(Written {
                file: canon(&first),
                made: vec![canon(&notes.path().join("assets"))],
            }),
        }
    );
    assert_eq!(fs::read(&first).unwrap(), png);
    // The same name again, even with the same bytes: `-2`, then `-3`;
    // what is there is kept.
    let other = encoded(image::ImageFormat::Png);
    for n in 2..=3 {
        let p = place_bytes(
            &pasted(ImageFormat::Png, other.clone()),
            "20261213-101500",
            &plan,
        );
        assert_eq!(
            p.unwrap().dest,
            format!("assets/pasted-20261213-101500-{n}.png")
        );
    }
    assert_eq!(fs::read(&first).unwrap(), png);
    let jpg = encoded(image::ImageFormat::Jpeg);
    let p = place_bytes(
        &pasted(ImageFormat::Jpeg, jpg.clone()),
        "20261213-101501",
        &plan,
    );
    assert_eq!(p.unwrap().dest, "assets/pasted-20261213-101501.jpg");
    assert_eq!(
        fs::read(notes.path().join("assets/pasted-20261213-101501.jpg")).unwrap(),
        jpg
    );
    // Nothing hidden is left behind.
    assert_eq!(
        listing_of(&notes.path().join("assets")),
        [
            "pasted-20261213-101500-2.png",
            "pasted-20261213-101500-3.png",
            "pasted-20261213-101500.png",
            "pasted-20261213-101501.jpg"
        ]
    );
}

#[test]
fn pasted_bmp_and_tiff_become_png() {
    use super::place_bytes;
    use gpui_kit::ImageFormat;
    let notes = tempfile::tempdir().unwrap();
    let doc = notes.path().join("doc.md");
    let plan = Plan::new(Some(&doc), None, None);
    for (format, from) in [
        (ImageFormat::Bmp, image::ImageFormat::Bmp),
        (ImageFormat::Tiff, image::ImageFormat::Tiff),
    ] {
        let stamp = format!("{format:?}");
        let p = place_bytes(&pasted(format, encoded(from)), &stamp, &plan).unwrap();
        assert_eq!(p.dest, format!("assets/pasted-{stamp}.png"));
        let bytes = fs::read(notes.path().join(format!("assets/pasted-{stamp}.png"))).unwrap();
        let back = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
            .unwrap()
            .to_rgba8();
        assert_eq!(back.dimensions(), (2, 2));
        assert_eq!(back.get_pixel(1, 1).0, [10, 20, 30, 255]);
    }
    // Bytes that are no BMP: refused, nothing written.
    let bad = place_bytes(&pasted(ImageFormat::Bmp, b"nope".to_vec()), "bad", &plan);
    assert!(bad.unwrap_err().starts_with("the pasted image: "));
    assert_eq!(
        listing_of(&notes.path().join("assets")),
        ["pasted-Bmp.png", "pasted-Tiff.png"]
    );
}

#[test]
fn pasted_images_too_large_to_show_are_refused_from_their_header() {
    use super::place_bytes;
    use gpui_kit::ImageFormat;
    let notes = tempfile::tempdir().unwrap();
    let doc = notes.path().join("doc.md");
    let plan = Plan::new(Some(&doc), None, None);
    // A BMP's headers claiming 20000 x 20000 pixels (1.6 GB of them),
    // and no pixels: refused before any is decoded.
    let mut bmp = b"BM".to_vec();
    for v in [54u32, 0, 54, 40, 20_000, 20_000] {
        bmp.extend_from_slice(&v.to_le_bytes());
    }
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&[0; 24]);
    assert_eq!(bmp.len(), 54);
    let p = place_bytes(&pasted(ImageFormat::Bmp, bmp), "big", &plan);
    assert_eq!(
        p.unwrap_err(),
        "the pasted image: too large to show (20000 x 20000)"
    );
    // Wider than Live Preview draws, though small as a file.
    let p = place_bytes(
        &pasted(ImageFormat::Png, crate::images::tests_png(16385, 1)),
        "wide",
        &plan,
    );
    assert_eq!(
        p.unwrap_err(),
        "the pasted image: too large to show (16385 x 1)"
    );
    assert!(!notes.path().join("assets").exists());
}

/// A paste that fails leaves nothing behind: no file, and no folder
/// it made.
#[test]
fn a_failed_paste_leaves_no_file_or_folder() {
    use super::place_bytes;
    use gpui_kit::ImageFormat;
    let notes = tempfile::tempdir().unwrap();
    let doc = notes.path().join("doc.md");
    #[cfg(unix)]
    let png = || pasted(ImageFormat::Png, crate::images::tests_png(1, 1));
    // A folder setting a link can't name (`\` on Unix): refused once
    // the folders exist, and they are taken away again.
    #[cfg(unix)]
    for setting in ["a\\b", "x/y\\z"] {
        let plan = Plan::new(Some(&doc), None, Some(setting));
        let e = place_bytes(&png(), "s", &plan).unwrap_err();
        assert!(e.contains("can't name"), "{e}");
        assert!(listing_of(notes.path()).is_empty(), "{setting}");
    }
    // Larger than MAX_FILE (a header, then padding): refused before
    // `assets/` is made.
    let mut big = crate::images::tests_png(1, 1);
    big.resize(crate::images::MAX_FILE as usize + 1, 0);
    let plan = Plan::new(Some(&doc), None, None);
    let e = place_bytes(&pasted(ImageFormat::Png, big), "s", &plan).unwrap_err();
    assert!(e.contains("larger than 64 MiB"), "{e}");
    assert!(listing_of(notes.path()).is_empty());
    // A folder that was there already is kept, even empty.
    fs::create_dir(notes.path().join("kept")).unwrap();
    #[cfg(unix)]
    {
        let plan = Plan::new(Some(&doc), None, Some("kept/a\\b"));
        assert!(place_bytes(&png(), "s", &plan).is_err());
        assert_eq!(listing_of(notes.path()), ["kept"]);
        assert!(listing_of(&notes.path().join("kept")).is_empty());
    }
}

#[test]
fn float_images_become_16_bit_png_and_the_encoder_stops_at_its_cap() {
    use super::{encode_png, place_bytes};
    let float = image::DynamicImage::ImageRgba32F(image::Rgba32FImage::from_pixel(
        2,
        2,
        image::Rgba([1.0, 0.5, 0.0, 1.0]),
    ));
    let png = encode_png(float.clone(), 1 << 20).unwrap();
    let back = image::load_from_memory_with_format(&png, image::ImageFormat::Png).unwrap();
    assert!(matches!(back, image::DynamicImage::ImageRgba16(_)));
    let px = back.to_rgba16().get_pixel(1, 1).0;
    assert_eq!((px[0], px[2], px[3]), (65535, 0, 65535));
    // A float TIFF, pasted: a PNG.
    let mut tiff = std::io::Cursor::new(Vec::new());
    float.write_to(&mut tiff, image::ImageFormat::Tiff).unwrap();
    let notes = tempfile::tempdir().unwrap();
    let doc = notes.path().join("doc.md");
    let plan = Plan::new(Some(&doc), None, None);
    let tiff = pasted(gpui_kit::ImageFormat::Tiff, tiff.into_inner());
    let p = place_bytes(&tiff, "f", &plan).unwrap();
    assert_eq!(p.dest, "assets/pasted-f.png");
    // Past the cap, the encoder is stopped.
    let noise = image::RgbaImage::from_fn(64, 64, |x, y| {
        image::Rgba([(x * 7 + y * 13) as u8, (x * y) as u8, (x ^ y) as u8, 255])
    });
    let e = encode_png(image::DynamicImage::ImageRgba8(noise), 100).unwrap_err();
    assert!(e.contains("as PNG, which is not written"), "{e}");
}

#[test]
fn pasted_images_follow_the_setting_and_refuse_untitled() {
    use super::{pasted_extension, place_bytes};
    use gpui_kit::ImageFormat;
    let notes = tempfile::tempdir().unwrap();
    let doc = notes.path().join("doc.md");
    let png = || pasted(ImageFormat::Png, crate::images::tests_png(1, 1));
    let p = place_bytes(&png(), "s", &Plan::new(Some(&doc), None, Some("img/x")));
    assert_eq!(p.unwrap().dest, "img/x/pasted-s.png");
    // An empty setting: beside the Document.
    let p = place_bytes(&png(), "s", &Plan::new(Some(&doc), None, Some("")));
    assert_eq!(p.unwrap().dest, "pasted-s.png");
    assert!(place_bytes(&png(), "s", &Plan::new(None, None, None)).is_err());
    for f in [ImageFormat::Svg, ImageFormat::Ico, ImageFormat::Pnm] {
        assert_eq!(pasted_extension(f), None);
        assert!(place_bytes(&pasted(f, vec![1]), "t", &Plan::new(Some(&doc), None, None)).is_err());
    }
    assert_eq!(pasted_extension(ImageFormat::Webp), Some("webp"));
    assert_eq!(pasted_extension(ImageFormat::Gif), Some("gif"));
}

#[test]
fn images_from_elsewhere_are_copied_and_never_overwrite() {
    let notes = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let doc = notes.path().join("doc.md");
    let src = outside.path().join("my pic.png");
    fs::write(&src, b"one").unwrap();
    let plan = Plan::new(Some(&doc), None, None);
    let placed = place(&src, &plan).unwrap();
    assert_eq!(placed.dest, "assets/my%20pic.png");
    assert_eq!(placed.alt, "my pic");
    let copy = notes.path().join("assets/my pic.png");
    assert_eq!(fs::read(&copy).unwrap(), b"one");
    // The same bytes again: the copy is reused.
    assert_eq!(place(&src, &plan).unwrap().dest, "assets/my%20pic.png");
    // Other bytes of the same name: a new name, the first kept.
    let other = tempfile::tempdir().unwrap();
    let src2 = other.path().join("my pic.png");
    fs::write(&src2, b"two").unwrap();
    assert_eq!(place(&src2, &plan).unwrap().dest, "assets/my%20pic-1.png");
    assert_eq!(fs::read(&copy).unwrap(), b"one");
    assert_eq!(
        fs::read(notes.path().join("assets/my pic-1.png")).unwrap(),
        b"two"
    );
    // The original is untouched.
    assert_eq!(fs::read(&src).unwrap(), b"one");
}

/// What already holds a copy's name is only reused when it is a
/// regular file with the same bytes: anything else, even one that
/// can't be read or would block a read, means trying the next name.
#[cfg(unix)]
#[test]
fn a_name_held_by_something_other_than_a_file_is_skipped() {
    let notes = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let doc = notes.path().join("doc.md");
    // Empty, as a FIFO's length is: only the read could tell them apart.
    let src = outside.path().join("pic.png");
    fs::write(&src, b"").unwrap();
    let assets = notes.path().join("assets");
    fs::create_dir(&assets).unwrap();
    std::os::unix::fs::symlink(notes.path().join("gone"), assets.join("pic.png")).unwrap();
    fs::create_dir(assets.join("pic-1.png")).unwrap();
    let fifo = std::process::Command::new("mkfifo")
        .arg(assets.join("pic-2.png"))
        .status()
        .unwrap();
    assert!(fifo.success());
    // A symlink to a file with the same bytes is not reused either.
    fs::write(notes.path().join("same.png"), b"").unwrap();
    std::os::unix::fs::symlink(notes.path().join("same.png"), assets.join("pic-3.png")).unwrap();
    let plan = Plan::new(Some(&doc), None, None);
    assert_eq!(place(&src, &plan).unwrap().dest, "assets/pic-4.png");
    assert!(assets.join("pic-4.png").is_file());
}

/// The files in `dir`, sorted, hidden ones included.
fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// A copy leaves no hidden file behind, refuses an image larger than
/// the canvas reads, and an image already in the attachments folder is
/// its own copy.
#[test]
fn copies_are_capped_and_leave_nothing_behind() {
    let notes = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let doc = notes.path().join("doc.md");
    let assets = notes.path().join("assets");
    let plan = Plan::new(Some(&doc), None, None);
    let src = outside.path().join("a.png");
    fs::write(&src, b"a").unwrap();
    assert_eq!(place(&src, &plan).unwrap().dest, "assets/a.png");
    assert_eq!(listing(&assets), ["a.png"]);

    let big = outside.path().join("big.png");
    fs::File::create(&big)
        .unwrap()
        .set_len(crate::images::MAX_FILE + 1)
        .unwrap();
    let e = place(&big, &plan).unwrap_err();
    assert!(e.starts_with("big.png: larger than 64 MiB"), "{e}");
    assert_eq!(listing(&assets), ["a.png"]);

    // The attachments folder outside the Document's: an image in it
    // is linked where it is, not copied beside itself.
    let shared = tempfile::tempdir().unwrap();
    let pic = shared.path().join("b.png");
    fs::write(&pic, b"b").unwrap();
    let setting = canon(shared.path()).to_string_lossy().into_owned();
    let plan = Plan::new(Some(&doc), None, Some(&setting));
    assert_eq!(
        place(&pic, &plan).unwrap().dest,
        link_dest(&canon(&pic), &canon(notes.path())).unwrap()
    );
    assert_eq!(listing(shared.path()), ["b.png"]);
}

/// Without hard links, a copy still never replaces a file.
#[test]
fn publishing_without_hard_links_never_overwrites() {
    let d = tempfile::tempdir().unwrap();
    let (tmp, to) = (d.path().join(".t"), d.path().join("a.png"));
    fs::write(&tmp, b"new").unwrap();
    fs::write(&to, b"old").unwrap();
    let mut links = false;
    let e = publish(&tmp, &to, &mut links).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&to).unwrap(), b"old");
    let free = d.path().join("a-1.png");
    publish(&tmp, &free, &mut links).unwrap();
    assert_eq!(fs::read(&free).unwrap(), b"new");
    assert!(!tmp.exists());
    // With them, the copy keeps both names until its guard goes.
    fs::write(&tmp, b"x").unwrap();
    let mut links = true;
    publish(&tmp, &d.path().join("b.png"), &mut links).unwrap();
    assert!(links);
    assert_eq!(fs::read(d.path().join("b.png")).unwrap(), b"x");
}

/// A symlink is copied under its own name, not its target's.
#[cfg(unix)]
#[test]
fn a_symlink_is_copied_under_its_own_name() {
    let notes = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let doc = notes.path().join("doc.md");
    let target = outside.path().join("blob.dat");
    fs::write(&target, b"png").unwrap();
    let link = outside.path().join("pic.png");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let placed = place(&link, &Plan::new(Some(&doc), None, None)).unwrap();
    assert_eq!(
        (placed.alt.as_str(), placed.dest.as_str()),
        ("pic", "assets/pic.png")
    );
    assert_eq!(
        fs::read(notes.path().join("assets/pic.png")).unwrap(),
        b"png"
    );
}

#[test]
fn images_inside_the_documents_folder_or_the_folder_stay_put() {
    let root = tempfile::tempdir().unwrap();
    let sub = root.path().join("docs");
    let pics = root.path().join("pics");
    fs::create_dir_all(sub.join("img")).unwrap();
    fs::create_dir_all(&pics).unwrap();
    fs::write(sub.join("img/a.png"), b"a").unwrap();
    fs::write(pics.join("b.png"), b"b").unwrap();
    let doc = sub.join("doc.md");
    let folder = canon(root.path());
    let plan = Plan::new(Some(&doc), Some(&folder), None);
    assert_eq!(
        place(&sub.join("img/a.png"), &plan).unwrap().dest,
        "img/a.png"
    );
    assert_eq!(
        place(&pics.join("b.png"), &plan).unwrap().dest,
        "../pics/b.png"
    );
    assert!(!sub.join("assets").exists(), "nothing was copied");
    // Without the Folder, the one outside the Document's folder is copied.
    let plan = Plan::new(Some(&doc), None, None);
    assert_eq!(
        place(&pics.join("b.png"), &plan).unwrap().dest,
        "assets/b.png"
    );
    // An empty setting links it in place.
    let plan = Plan::new(Some(&doc), None, Some(""));
    assert_eq!(
        place(&pics.join("b.png"), &plan).unwrap().dest,
        "../pics/b.png"
    );
}

#[test]
fn an_untitled_document_links_in_place_by_absolute_path() {
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("a b.png");
    fs::write(&src, b"a").unwrap();
    let placed = place(&src, &Plan::new(None, None, None)).unwrap();
    assert_eq!(placed.dest, absolute_dest(&canon(&src)).unwrap());
    assert!(placed.dest.ends_with("/a%20b.png"), "{}", placed.dest);
}

#[test]
fn missing_files_and_folders_are_refused_by_name() {
    let d = tempfile::tempdir().unwrap();
    let plan = Plan::new(Some(&d.path().join("doc.md")), None, None);
    let e = place(&d.path().join("gone.png"), &plan).unwrap_err();
    assert!(e.starts_with("gone.png: "), "{e}");
    fs::create_dir(d.path().join("dir.png")).unwrap();
    assert_eq!(
        place(&d.path().join("dir.png"), &plan).unwrap_err(),
        "dir.png: not a file"
    );
}

const A: &str = "![a](a.png)";
const B: &str = "![b](b.png)";

#[gpui_kit::test]
fn on_an_empty_line_each_image_is_its_own_block(cx: &mut TestAppContext) {
    let doc = "one\r\n\r\n\r\ntwo\r\n";
    let w = editor(cx, doc);
    w.update(cx, |e, _, _| {
        let at = doc.find("\r\n\r\n\r\n").unwrap() + 4;
        assert!(e.insert_images(&[A.into(), B.into()], Spot::At(at)));
        assert_eq!(
            e.buffer.text(),
            format!("one\r\n\r\n{A}\r\n\r\n{B}\r\n\r\ntwo\r\n")
        );
        assert_eq!(e.view.caret, e.buffer.text().find(B).unwrap() + B.len());
        // One undo step, back to the bytes as they were.
        e.undo();
        assert_eq!(e.buffer.text(), doc);
    })
    .unwrap();
}

/// An empty line of a code block or Front Matter is its text: images
/// go there as they are, with no blank lines added around them.
#[gpui_kit::test]
fn in_literal_blocks_an_empty_line_gets_no_blank_lines(cx: &mut TestAppContext) {
    for (doc, at) in [
        ("```\na\n\nb\n```\n", 6),
        ("- item\n\n  ```\n  a\n\n  b\n  ```\n", 18),
        ("---\nt: 1\n\nu: 2\n---\n\nx\n", 9),
    ] {
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            assert_eq!(e.buffer.line_text(e.buffer.line_of(at)), "", "{doc:?}");
            assert!(e.insert_images(&[A.into()], Spot::At(at)));
            let mut want = doc.to_string();
            want.insert_str(at, A);
            assert_eq!(e.buffer.text(), want);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn in_text_images_go_inline_at_the_drop_point(cx: &mut TestAppContext) {
    let doc = "hello world\n";
    let w = editor(cx, doc);
    w.update(cx, |e, _, _| {
        // A selection elsewhere is not replaced by a drop.
        e.select_range(0..5);
        assert!(e.insert_images(&[A.into(), B.into()], Spot::At(6)));
        assert_eq!(e.buffer.text(), format!("hello {A} {B}world\n"));
        assert_eq!(
            (e.view.anchor, e.view.caret),
            (6 + A.len() + 1 + B.len(), 6 + A.len() + 1 + B.len())
        );
        e.undo();
        assert_eq!(e.buffer.text(), doc);
        // A paste replaces the selection.
        e.select_range(0..5);
        assert!(e.insert_images(&[A.into()], e.selection_spot()));
        assert_eq!(e.buffer.text(), format!("{A} world\n"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn locked_documents_and_bad_offsets_refuse(cx: &mut TestAppContext) {
    let doc = "héllo\n";
    let w = editor(cx, doc);
    w.update(cx, |e, _, _| {
        assert!(!e.insert_images(&[A.into()], Spot::At(2)), "inside a char");
        assert!(!e.insert_images(&[A.into()], Spot::At(99)));
        e.set_view_mode(crate::live::ViewMode::Reading);
        assert!(!e.insert_images(&[A.into()], Spot::At(0)));
        e.finish_image_files(
            vec![Ok(Placed {
                alt: "a".into(),
                dest: "a.png".into(),
                written: None,
            })],
            Spot::At(0),
            e.buffer.revision(),
            None,
        );
        assert!(e.status.text().unwrap().contains("Reading Mode"));
        e.set_view_mode(crate::live::ViewMode::Live);
        e.read_only = Some("x".into());
        assert!(!e.insert_images(&[A.into()], Spot::At(0)));
        assert_eq!(e.buffer.text(), doc);
        assert!(!e.buffer.is_dirty());
    })
    .unwrap();
}

/// A pasted image's file, when the image is not inserted, is taken
/// away again; a dropped file never is.
#[gpui_kit::test]
fn a_refused_paste_removes_the_file_it_wrote(cx: &mut TestAppContext) {
    // The status bar's Notice has a gpui-kit button.
    crate::ribbon::init_for_tests(cx);
    let d = tempfile::tempdir().unwrap();
    let (pasted, dropped) = (d.path().join("pasted.png"), d.path().join("dropped.png"));
    fs::write(&pasted, b"p").unwrap();
    fs::write(&dropped, b"d").unwrap();
    let placed = || {
        vec![
            Ok(Placed {
                alt: String::new(),
                dest: "pasted.png".into(),
                written: Some(Written {
                    file: pasted.clone(),
                    made: vec![],
                }),
            }),
            Ok(Placed {
                alt: "d".into(),
                dest: "dropped.png".into(),
                written: None,
            }),
        ]
    };
    let w = editor(cx, "x\n");
    // Saved elsewhere meanwhile: refused, and taken away (off the UI
    // thread) once the background has run.
    w.update(cx, |e, _, cx| {
        e.insert_when_placed(Task::ready(placed()), Spot::At(0), cx);
        e.path = Some(d.path().join("other.md"));
    })
    .unwrap();
    cx.run_until_parked();
    w.update(cx, |e, _, cx| {
        assert!(e.status.text().unwrap().contains("saved elsewhere"));
        assert!(!pasted.exists());
        assert!(dropped.exists());
        // Inserted: kept.
        fs::write(&pasted, b"p").unwrap();
        e.path = None;
        e.insert_when_placed(Task::ready(placed()), Spot::At(0), cx);
    })
    .unwrap();
    cx.run_until_parked();
    w.update(cx, |e, _, _| {
        assert_eq!(e.buffer.text(), "![](pasted.png) ![d](dropped.png)x\n");
        assert!(pasted.exists());
    })
    .unwrap();
}

/// Found by the Greptile review: a pasted image refused once written
/// (Reading Mode came on before it landed) took its file away but
/// left the `assets/` folder the paste made for it.
#[gpui_kit::test]
fn a_refused_paste_removes_the_folders_it_made(cx: &mut TestAppContext) {
    // The status bar's Notice has a gpui-kit button.
    crate::ribbon::init_for_tests(cx);
    use super::place_bytes;
    use gpui_kit::ImageFormat;
    let d = tempfile::tempdir().unwrap();
    let doc = d.path().join("doc.md");
    let png = || pasted(ImageFormat::Png, crate::images::tests_png(1, 1));
    let w = editor(cx, "x\n");
    let refuse = |cx: &mut TestAppContext, placed: Vec<Result<Placed, String>>| {
        w.update(cx, |e, _, cx| {
            e.path = Some(doc.clone());
            e.view.mode = crate::live::ViewMode::Reading;
            e.insert_when_placed(Task::ready(placed), Spot::At(0), cx);
        })
        .unwrap();
        cx.run_until_parked();
        w.update(cx, |e, _, _| {
            assert!(e.status.text().unwrap().contains("Reading Mode"));
            assert_eq!(e.buffer.text(), "x\n");
        })
        .unwrap();
    };
    // The default folder, and a nested one: every folder made goes.
    for setting in [None, Some("pics/2026/dec")] {
        let plan = Plan::new(Some(&doc), None, setting);
        let placed = place_bytes(&png(), "s", &plan).unwrap();
        assert!(!listing_of(d.path()).is_empty());
        refuse(cx, vec![Ok(placed)]);
        assert!(listing_of(d.path()).is_empty(), "{setting:?}");
    }
    // A folder made for this paste that now holds something else (a
    // second paste's image), and one that was there before: kept.
    let plan = Plan::new(Some(&doc), None, Some("new/deep"));
    let first = place_bytes(&png(), "s", &plan).unwrap();
    let second = place_bytes(&png(), "t", &plan).unwrap();
    // The second shares the folders the first made, unsettled still.
    assert_eq!(
        second.written.as_ref().unwrap().made,
        first.written.as_ref().unwrap().made
    );
    refuse(cx, vec![Ok(first)]);
    assert_eq!(listing_of(&d.path().join("new/deep")), ["pasted-t.png"]);
    fs::create_dir(d.path().join("kept")).unwrap();
    let plan = Plan::new(Some(&doc), None, Some("kept"));
    let third = place_bytes(&png(), "u", &plan).unwrap();
    refuse(cx, vec![Ok(third)]);
    assert!(d.path().join("kept").is_dir());
    assert!(listing_of(&d.path().join("kept")).is_empty());
}

/// Found by the Neon review: the folders a paste owns are the ones
/// `create_dir` itself made, deepest first, never one found there; and
/// what stands in a made folder's place later (a link to a folder, on
/// Windows taken away by `remove_dir` however full its target) is kept.
#[test]
fn only_folders_made_here_are_owned_and_links_are_never_removed() {
    use super::{make_dirs, remove_empty};
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join("a")).unwrap();
    let mut made = vec![];
    make_dirs(&d.path().join("a/b/c"), &mut made).unwrap();
    assert_eq!(
        made,
        [canon(&d.path().join("a/b/c")), canon(&d.path().join("a/b"))]
    );
    let mut again = vec![];
    make_dirs(&d.path().join("a/b/c"), &mut again).unwrap();
    assert!(again.is_empty());
    fs::write(d.path().join("f"), b"").unwrap();
    assert!(make_dirs(&d.path().join("f"), &mut again).is_err());
    assert!(make_dirs(&d.path().join("f/g"), &mut again).is_err());
    assert!(again.is_empty());
    // A folder made for a paste, replaced since by a link to a full one.
    let full = d.path().join("full");
    fs::create_dir(&full).unwrap();
    fs::write(full.join("keep.png"), b"k").unwrap();
    let link = d.path().join("link");
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&full, &link);
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_dir(&full, &link);
    // Windows makes symlinks only with Developer Mode on.
    if linked.is_ok() {
        remove_empty(std::slice::from_ref(&link));
        assert!(fs::symlink_metadata(&link).is_ok());
        assert_eq!(listing_of(&full), ["keep.png"]);
    }
    remove_empty(&made);
    assert_eq!(listing_of(&d.path().join("a")), Vec::<String>::new());
}

/// Found by the Neon review: a batch removed item by item kept the
/// folder the first paste made while the second's image was still in
/// it, and the second, which made none, left it behind.
#[test]
fn a_refused_batch_removes_its_files_then_its_folders() {
    use super::{place_bytes, remove_written};
    use gpui_kit::ImageFormat;
    let d = tempfile::tempdir().unwrap();
    let plan = Plan::new(Some(&d.path().join("doc.md")), None, Some("new/deep"));
    let png = || pasted(ImageFormat::Png, crate::images::tests_png(1, 1));
    let first = place_bytes(&png(), "s", &plan).unwrap().written.unwrap();
    let second = place_bytes(&png(), "t", &plan).unwrap().written.unwrap();
    // The second made no folder, but shares the first's.
    assert_eq!(second.made, first.made);
    remove_written(&[first, second]);
    assert!(listing_of(d.path()).is_empty());
}

/// Found by Greptile: two refused pastes cleaned up one at a time left
/// the folder the first made. Its cleanup kept it for the second's
/// image, and the second, which made none, never took it away.
#[test]
fn refused_pastes_cleaned_up_one_at_a_time_leave_no_folder() {
    use super::{place_bytes, remove_written, settle_written};
    use gpui_kit::ImageFormat;
    let d = tempfile::tempdir().unwrap();
    let plan = Plan::new(Some(&d.path().join("doc.md")), None, Some("new/deep"));
    let png = || pasted(ImageFormat::Png, crate::images::tests_png(1, 1));
    let first = place_bytes(&png(), "s", &plan).unwrap().written.unwrap();
    let second = place_bytes(&png(), "t", &plan).unwrap().written.unwrap();
    remove_written(std::slice::from_ref(&first));
    assert_eq!(listing_of(&d.path().join("new/deep")).len(), 1);
    remove_written(std::slice::from_ref(&second));
    assert!(listing_of(d.path()).is_empty());
    // Either order, and an inserted paste keeps the folder with its
    // image, though the refused one settles last.
    let first = place_bytes(&png(), "u", &plan).unwrap().written.unwrap();
    let second = place_bytes(&png(), "v", &plan).unwrap().written.unwrap();
    settle_written(std::slice::from_ref(&second), &[]);
    remove_written(std::slice::from_ref(&first));
    assert_eq!(
        listing_of(&d.path().join("new/deep")),
        [second.file.file_name().unwrap().to_string_lossy()]
    );
    // A paste into a folder that is no unsettled paste's owns nothing.
    let third = place_bytes(&png(), "w", &plan).unwrap().written.unwrap();
    assert!(third.made.is_empty());
    remove_written(std::slice::from_ref(&third));
    assert_eq!(listing_of(&d.path().join("new/deep")).len(), 1);
}

/// Found by Greptile: the folder could go between being made and the
/// file being written into it, before the retry covered that step.
/// The whole of it, folder and all, is done again.
#[test]
fn a_folder_gone_before_the_write_is_made_again_with_it() {
    use super::in_dir;
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("a/assets");
    let mut made = vec![];
    let calls = std::cell::Cell::new(0);
    let (at, ()) = in_dir(&dir, &mut made, |at| {
        calls.set(calls.get() + 1);
        if calls.get() == 1 {
            fs::remove_dir(at).unwrap();
            fs::remove_dir(at.parent().unwrap()).unwrap();
            return Err(std::io::ErrorKind::NotFound.into());
        }
        fs::write(at.join("x"), b"x")
    })
    .unwrap();
    assert_eq!(calls.get(), 2);
    assert_eq!(at, canon(&dir));
    assert_eq!(listing_of(&dir), ["x"]);
    assert!(made.contains(&canon(&dir)));
}

/// Found by the Neon review: a refused paste's cleanup can take away
/// a shared folder, empty for a moment, just as another paste or drop
/// writes into it. The folder is made again, once, and owned anew.
#[test]
fn a_folder_taken_away_meanwhile_is_made_again() {
    use super::in_dir;
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join("assets");
    let mut made = vec![];
    in_dir(&dir, &mut made, |d| fs::write(d.join("x"), b"x")).unwrap();
    assert_eq!(made, [canon(&dir)]);
    assert_eq!(listing_of(&dir), ["x"]);
    // Another error is not retried.
    let calls = std::cell::Cell::new(0);
    let e = in_dir(&dir, &mut made, |_| -> std::io::Result<()> {
        calls.set(calls.get() + 1);
        Err(std::io::Error::other("no"))
    });
    assert!(e.is_err());
    assert_eq!(calls.get(), 1);
}

/// Found by the Neon review: the folders a paste made were kept as
/// the attachments folder was named, so a Document path or setting
/// with `..` in it gave `new/..` (the Document's own folder) as one,
/// and a relative one gave paths that change with the working folder.
#[test]
fn the_folders_a_paste_made_are_canonical() {
    use super::place_bytes;
    use gpui_kit::ImageFormat;
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join("sub")).unwrap();
    let doc = d.path().join("sub/../doc.md");
    let plan = Plan::new(Some(&doc), None, Some("new/../assets"));
    let png = pasted(ImageFormat::Png, crate::images::tests_png(1, 1));
    let w = place_bytes(&png, "s", &plan).unwrap().written.unwrap();
    let assets = canon(&d.path().join("assets"));
    // Unix makes `new` on the way to `new/..`; Windows folds `new/..`
    // away before it reaches the disk, so makes `assets` alone.
    let mut expected = vec![assets];
    if cfg!(not(windows)) {
        expected.push(canon(&d.path().join("new")));
    }
    assert_eq!(w.made, expected);
    assert!(!w.made.contains(&canon(d.path())));
    super::remove_written(&[w]);
    assert_eq!(listing_of(d.path()), ["sub"]);
}

#[gpui_kit::test]
fn an_edit_before_the_copy_ends_moves_the_images_to_the_caret(cx: &mut TestAppContext) {
    let w = editor(cx, "abc\n");
    w.update(cx, |e, _, _| {
        let rev = e.buffer.revision();
        e.move_to(3, false, false);
        e.insert("d", true);
        let placed = vec![
            Ok(Placed {
                alt: "a".into(),
                dest: "a.png".into(),
                written: None,
            }),
            Err("gone.png: not found".into()),
        ];
        e.finish_image_files(placed, Spot::At(0), rev, None);
        assert_eq!(e.buffer.text(), format!("abcd{A}\n"));
        assert_eq!(e.status.text(), Some("Not inserted: gone.png: not found."));
    })
    .unwrap();
}

/// A paste replaces the selection it was made over; if the selection
/// changed before the copy ended, the images go at the caret instead.
#[gpui_kit::test]
fn a_selection_changed_before_the_copy_ends_is_not_replaced(cx: &mut TestAppContext) {
    let a = || {
        vec![Ok(Placed {
            alt: "a".into(),
            dest: "a.png".into(),
            written: None,
        })]
    };
    let w = editor(cx, "say hi\n");
    w.update(cx, |e, _, _| {
        let rev = e.buffer.revision();
        e.select_range(4..6);
        let spot = e.selection_spot();
        e.finish_image_files(a(), spot, rev, None);
        assert_eq!(e.buffer.text(), format!("say {A}\n"));
        e.undo();
        e.select_range(4..6);
        let (rev, spot) = (e.buffer.revision(), e.selection_spot());
        e.select_range(0..3);
        e.finish_image_files(a(), spot, rev, None);
        assert_eq!(e.buffer.text(), format!("say{A} hi\n"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn dropped_files_are_copied_then_inserted(cx: &mut TestAppContext) {
    let notes = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let doc = notes.path().join("doc.md");
    fs::write(&doc, "text\n").unwrap();
    let src = outside.path().join("shot.png");
    fs::write(&src, crate::images::tests_png(2, 2)).unwrap();
    let pdf = outside.path().join("paper.pdf");
    fs::write(&pdf, b"%PDF").unwrap();
    // The status bar's Notice has a gpui-kit button.
    crate::ribbon::init_for_tests(cx);
    let w = cx.add_window(|_, cx| Editor::open(Some(doc.clone()), cx.focus_handle()));
    w.update(cx, |e, _, cx| {
        assert!(e.insert_image_files(&[src.clone(), pdf.clone()], Spot::At(5), cx));
    })
    .unwrap();
    cx.run_until_parked();
    w.update(cx, |e, _, _| {
        assert_eq!(e.buffer.text(), "text\n\n![shot](assets/shot.png)\n");
        assert!(e.status.text().unwrap().contains("paper.pdf"));
    })
    .unwrap();
    assert!(notes.path().join("assets/shot.png").is_file());
}
/// The window point mid-way down `line` of the active Document, `dx`
/// into its text.
fn point_at(
    cx: &mut TestAppContext,
    w: WindowHandle<crate::workspace::Workspace>,
    line: usize,
    dx: f32,
) -> gpui_kit::Point<gpui_kit::Pixels> {
    w.update(cx, |ws, _, cx| {
        let e = ws.active_editor().unwrap().read(cx);
        let l = e.view.layout.as_ref().expect("painted");
        let b = l.bounds;
        gpui_kit::point(
            l.text_left + gpui_kit::px(dx),
            b.top() + gpui_kit::px(crate::PAD + crate::LINE_H * (line as f32 + 0.5)),
        )
    })
    .unwrap()
}

fn active_text(
    cx: &mut TestAppContext,
    w: WindowHandle<crate::workspace::Workspace>,
) -> (String, Option<usize>, String) {
    w.update(cx, |ws, _, cx| {
        let e = ws.active_editor().unwrap().read(cx);
        (e.buffer.text(), e.view.drop_hint, e.file_name())
    })
    .unwrap()
}

/// Files dragged from the OS, as GPUI delivers them: a drop caret
/// while over the canvas, then images at the drop point and Markdown
/// files opened.
#[gpui_kit::test]
fn os_file_drops_insert_images_and_open_markdown(cx: &mut TestAppContext) {
    use gpui_kit::{ExternalPaths, FileDropEvent, VisualTestContext};
    let d = tempfile::tempdir().unwrap();
    let doc = d.path().join("doc.md");
    fs::write(&doc, "hello\n\nworld\n").unwrap();
    let other = d.path().join("other.md");
    fs::write(&other, "# other\n").unwrap();
    let img = d.path().join("pic.png");
    fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
    crate::ribbon::init_for_tests(cx);
    let w = cx.add_window({
        let doc = doc.clone();
        move |window, cx| crate::workspace::Workspace::new(None, vec![doc], window, cx)
    });
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    vcx.run_until_parked();
    let paths = |p: &[&PathBuf]| ExternalPaths(p.iter().map(|p| (*p).clone()).collect());

    // A drag over the empty line shows where the images would go.
    let at = point_at(cx, w, 1, 4.0);
    vcx.simulate_event(FileDropEvent::Entered {
        position: at,
        paths: paths(&[&img, &other]),
    });
    vcx.simulate_event(FileDropEvent::Pending { position: at });
    assert_eq!(active_text(cx, w).1, Some(6));
    // It leaves the window: the drop caret goes.
    vcx.simulate_event(FileDropEvent::Exited);
    vcx.run_until_parked();
    assert_eq!(active_text(cx, w).1, None);

    // Dropped there: the image as its own block, the Markdown file
    // opened in a tab.
    vcx.simulate_event(FileDropEvent::Entered {
        position: at,
        paths: paths(&[&img, &other]),
    });
    vcx.simulate_event(FileDropEvent::Submit { position: at });
    vcx.run_until_parked();
    let doc_text = w
        .update(cx, |ws, _, cx| {
            let names: Vec<_> = ws.editors().map(|e| e.read(cx).file_name()).collect();
            assert_eq!(names, ["doc.md", "other.md"]);
            ws.editors().next().unwrap().read(cx).buffer.text()
        })
        .unwrap();
    assert_eq!(doc_text, "hello\n\n![pic](pic.png)\n\nworld\n");
    // Opened, so not named as not inserted.
    let status = w
        .update(cx, |ws, _, cx| {
            ws.editors()
                .next()
                .unwrap()
                .read(cx)
                .status
                .text()
                .map(str::to_owned)
        })
        .unwrap();
    assert!(status.is_none(), "{status:?}");
    assert!(
        !d.path().join("assets").exists(),
        "beside the Document: linked in place"
    );
    assert_eq!(active_text(cx, w).2, "other.md");
}

/// Images and a Markdown file dropped together on an Untitled tab
/// nobody typed in: the Markdown file opens in a new tab, as the
/// images are still on their way to this one.
#[gpui_kit::test]
fn a_mixed_drop_keeps_a_pristine_tab_for_its_images(cx: &mut TestAppContext) {
    use gpui_kit::{ExternalPaths, FileDropEvent, VisualTestContext};
    let d = tempfile::tempdir().unwrap();
    let other = d.path().join("other.md");
    fs::write(&other, "# other\n").unwrap();
    let img = d.path().join("pic.png");
    fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
    crate::ribbon::init_for_tests(cx);
    let w = cx.add_window(|window, cx| crate::workspace::Workspace::new(None, vec![], window, cx));
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    vcx.run_until_parked();
    assert!(w.update(cx, |ws, _, cx| ws.is_pristine(cx)).unwrap());
    let at = point_at(cx, w, 0, 4.0);
    vcx.simulate_event(FileDropEvent::Entered {
        position: at,
        paths: ExternalPaths([img.clone(), other.clone()].into_iter().collect()),
    });
    vcx.simulate_event(FileDropEvent::Submit { position: at });
    vcx.run_until_parked();
    let texts = w
        .update(cx, |ws, _, cx| {
            ws.editors()
                .map(|e| (e.read(cx).file_name(), e.read(cx).buffer.text()))
                .collect::<Vec<_>>()
        })
        .unwrap();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert!(texts[0].1.starts_with("![pic]("), "{texts:?}");
    assert_eq!(texts[1].0, "other.md");
}

/// Over a grid table's delimiter row, the drop caret shows the cell
/// the images go into: the header's first, as for a click there.
#[gpui_kit::test]
fn a_drop_on_a_delimiter_row_goes_where_its_caret_shows(cx: &mut TestAppContext) {
    use gpui_kit::{ExternalPaths, FileDropEvent, VisualTestContext};
    let d = tempfile::tempdir().unwrap();
    let doc = d.path().join("doc.md");
    fs::write(&doc, "text\n\n| a | b |\n|---|---|\n| c | d |\n").unwrap();
    let img = d.path().join("pic.png");
    fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
    crate::ribbon::init_for_tests(cx);
    let w = cx.add_window({
        let doc = doc.clone();
        move |window, cx| crate::workspace::Workspace::new(None, vec![doc], window, cx)
    });
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    vcx.run_until_parked();
    // Mid-way down the delimiter row (line 3), over its second column.
    let at = w
        .update(cx, |ws, _, cx| {
            ws.active_editor().unwrap().update(cx, |e, _| {
                let (b, left) = {
                    let l = e.view.layout.as_ref().expect("painted");
                    (l.bounds, l.text_left)
                };
                let g = e.geometry_rc();
                gpui_kit::point(
                    left + gpui_kit::px(60.),
                    b.top() + gpui_kit::px(crate::PAD + g.y_of(3) + g.height(3) / 2.),
                )
            })
        })
        .unwrap();
    vcx.simulate_event(FileDropEvent::Entered {
        position: at,
        paths: ExternalPaths([img.clone()].into_iter().collect()),
    });
    vcx.simulate_event(FileDropEvent::Pending { position: at });
    let header_a = "text\n\n| a".len();
    assert_eq!(active_text(cx, w).1, Some(header_a));
    vcx.simulate_event(FileDropEvent::Submit { position: at });
    vcx.run_until_parked();
    let text = active_text(cx, w).0;
    assert!(
        text.starts_with("text\n\n| a![pic](pic.png) | b |\n"),
        "{text:?}"
    );
}

/// No drop caret under an overlay over the canvas, where a drop would
/// not reach it.
#[gpui_kit::test]
fn no_drop_caret_under_an_overlay(cx: &mut TestAppContext) {
    use gpui_kit::{ExternalPaths, FileDropEvent, VisualTestContext};
    let d = tempfile::tempdir().unwrap();
    let doc = d.path().join("doc.md");
    fs::write(&doc, "hello\n\nworld\n").unwrap();
    let img = d.path().join("pic.png");
    fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
    crate::ribbon::init_for_tests(cx);
    let w = cx.add_window({
        let doc = doc.clone();
        move |window, cx| crate::workspace::Workspace::new(None, vec![doc], window, cx)
    });
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    vcx.run_until_parked();
    let at = point_at(cx, w, 1, 4.0);
    let drag = |vcx: &mut VisualTestContext| {
        vcx.simulate_event(FileDropEvent::Entered {
            position: at,
            paths: ExternalPaths([img.clone()].into_iter().collect()),
        });
        vcx.simulate_event(FileDropEvent::Pending { position: at });
    };
    drag(&mut vcx);
    assert_eq!(active_text(cx, w).1, Some(6), "uncovered: a drop caret");
    vcx.simulate_event(FileDropEvent::Exited);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.activate_window();
        window.dispatch_action(Box::new(crate::overlay::CommandPalette), cx)
    });
    vcx.run_until_parked();
    drag(&mut vcx);
    assert_eq!(active_text(cx, w).1, None);
}

/// A Markdown file dropped outside the canvas (here, the tab strip)
/// opens too; an image there inserts nothing.
#[gpui_kit::test]
fn markdown_dropped_on_the_tabs_opens(cx: &mut TestAppContext) {
    use gpui_kit::{ExternalPaths, FileDropEvent, VisualTestContext};
    let d = tempfile::tempdir().unwrap();
    let doc = d.path().join("doc.md");
    fs::write(&doc, "hello\n").unwrap();
    let other = d.path().join("other.md");
    fs::write(&other, "x\n").unwrap();
    let img = d.path().join("pic.png");
    fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
    crate::ribbon::init_for_tests(cx);
    let w = cx.add_window({
        let doc = doc.clone();
        move |window, cx| crate::workspace::Workspace::new(None, vec![doc], window, cx)
    });
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    vcx.run_until_parked();
    let top = gpui_kit::point(gpui_kit::px(40.), gpui_kit::px(4.));
    vcx.simulate_event(FileDropEvent::Entered {
        position: top,
        paths: ExternalPaths([img.clone(), other.clone()].into_iter().collect()),
    });
    vcx.simulate_event(FileDropEvent::Submit { position: top });
    vcx.run_until_parked();
    let (names, first) = w
        .update(cx, |ws, _, cx| {
            let names: Vec<_> = ws.editors().map(|e| e.read(cx).file_name()).collect();
            (names, ws.editors().next().unwrap().read(cx).buffer.text())
        })
        .unwrap();
    assert_eq!(names, ["doc.md", "other.md"]);
    assert_eq!(first, "hello\n");
}
/// Image files copied in the file manager paste as images in place of
/// the selection; a plain paste (Shift) pastes their text.
#[gpui_kit::test]
fn copied_image_files_paste_as_images(cx: &mut TestAppContext) {
    use gpui_kit::{ClipboardEntry, ClipboardItem, ClipboardString, ExternalPaths};
    cx.update(crate::bind_editor_keys);
    // The status bar's Notice has a gpui-kit button.
    crate::ribbon::init_for_tests(cx);
    let d = tempfile::tempdir().unwrap();
    let doc = d.path().join("doc.md");
    fs::write(&doc, "say hi\n").unwrap();
    let img = d.path().join("pic.png");
    fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
    // A paste inserts: a Markdown file with the images is named as not
    // inserted, not opened.
    let notes = d.path().join("notes.md");
    fs::write(&notes, "# notes\n").unwrap();
    let w = cx.add_window({
        let doc = doc.clone();
        move |_, cx| {
            let mut e = Editor::open(Some(doc), cx.focus_handle());
            e.select_range(4..6);
            e
        }
    });
    let mut vcx = gpui_kit::VisualTestContext::from_window(w.into(), cx);
    w.update(&mut vcx, |e, window, cx| window.focus(&e.view.focus, cx))
        .unwrap();
    let item = ClipboardItem {
        entries: vec![
            ClipboardEntry::ExternalPaths(ExternalPaths(
                [img.clone(), notes.clone()].into_iter().collect(),
            )),
            ClipboardEntry::String(ClipboardString::new("pic.png".into())),
        ],
    };
    let m = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    vcx.write_to_clipboard(item.clone());
    vcx.simulate_keystrokes(&format!("{m}-v"));
    vcx.run_until_parked();
    let (text, status) = w
        .update(&mut vcx, |e, _, _| {
            (e.buffer.text(), e.status.text().map(str::to_owned))
        })
        .unwrap();
    assert_eq!(text, "say ![pic](pic.png)\n");
    assert!(
        status
            .as_deref()
            .unwrap_or("")
            .starts_with("Not inserted: notes.md"),
        "{status:?}"
    );
    vcx.write_to_clipboard(item);
    vcx.simulate_keystrokes(&format!("{m}-shift-v"));
    vcx.run_until_parked();
    let text = w.update(&mut vcx, |e, _, _| e.buffer.text()).unwrap();
    assert_eq!(text, "say ![pic](pic.png)pic.png\n");
}
