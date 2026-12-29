//! Headless tests of images in the Editor: layout, error chips, and
//! remote consent with a fake fetcher.

use super::cache::DiskCache;
use super::consent::ConsentStore;
use super::fetch::Fetch;
use super::store::tests::{png, PANICS};
// Not a glob of `super`: GPUI's `test` macro would shadow the built-in one.
use super::{
    label, ImageSource, ImageStore, Look, Scope, Size, Status, CHIP_H, CHIP_W, GAP, MAX_H,
};
use crate::{Editor, LINE_H};
use gpui_kit::{TestAppContext, VisualTestContext, WindowHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Counts its calls, and answers with a PNG.
struct FakeFetch(Arc<AtomicUsize>);

impl Fetch for FakeFetch {
    fn get(&self, _url: &str) -> Result<Vec<u8>, String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(png(40, 20))
    }
}

struct Setup {
    dir: tempfile::TempDir,
    calls: Arc<AtomicUsize>,
}

impl Setup {
    fn consent_path(&self) -> PathBuf {
        self.dir.path().join("state/remote-images")
    }
}

/// A store with a fake fetcher, and its cache and consent file in a
/// temporary directory, which also holds the Documents and images.
fn setup(cx: &mut TestAppContext) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let s = Setup { dir, calls };
    let disk = DiskCache::new(s.dir.path().join("cache"), 1 << 24);
    let (consent, err) = ConsentStore::load(s.consent_path());
    assert!(err.is_none());
    let fetch = Arc::new(FakeFetch(s.calls.clone()));
    // The remote images bar is made of gpui-kit buttons.
    crate::ribbon::init_for_tests(cx);
    cx.update(|cx| ImageStore::install(disk, fetch, consent, cx));
    s
}

/// Open `name` in the setup's directory, holding `text`, and paint it
/// until every image's work is done.
fn open(
    cx: &mut TestAppContext,
    s: &Setup,
    name: &str,
    text: &str,
    folder: Option<&Path>,
) -> (WindowHandle<Editor>, VisualTestContext) {
    let path = s.dir.path().join(name);
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(&path, text).unwrap();
    let folder = folder.map(|f| std::fs::canonicalize(f).unwrap());
    let w = cx.add_window(move |_, cx| {
        let mut e = Editor::open(Some(path), cx.focus_handle());
        e.images.folder = folder;
        e
    });
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    settle(w, &mut vcx);
    (w, vcx)
}

/// Paint, let background work finish, and paint again, until nothing
/// changes.
fn settle(w: WindowHandle<Editor>, vcx: &mut VisualTestContext) {
    for _ in 0..4 {
        w.update(vcx, |_, _, cx| cx.notify()).unwrap();
        vcx.run_until_parked();
    }
}

fn look(e: &mut Editor, line: usize) -> Look {
    let b = e.block_image_at(line).expect("a block image");
    e.image_look(&b.src, false)
}

#[gpui_kit::test]
fn a_block_image_takes_its_scaled_height_and_keeps_the_text(cx: &mut TestAppContext) {
    let s = setup(cx);
    std::fs::write(s.dir.path().join("wide.png"), png(4000, 1000)).unwrap();
    std::fs::write(s.dir.path().join("small.png"), png(30, 20)).unwrap();
    std::fs::write(
        s.dir.path().join("pic.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="40"><rect width="60" height="40" fill="red"/></svg>"#,
    )
    .unwrap();
    let text = "# Title\n\n![wide](wide.png)\n\n![small](sm%61ll.png)\n\n[![v](<pic.svg>)](https://e.com)\n\ntext ![inline](small.png) here\n";
    let (w, mut vcx) = open(cx, &s, "doc.md", text, None);
    w.update(&mut vcx, |e, _, _| {
        let (col_w, scale) = e.view.metrics;
        let line_h = |e: &mut Editor, l| e.geometry().height(l);
        // Scaled down to the column, aspect ratio kept.
        let Look::Pixels(_, size) = look(e, 2) else {
            panic!("decoded")
        };
        assert_eq!((size.w, size.h), (4000, 1000));
        let (iw, ih) = Look::Sized(size).fit(col_w, scale);
        assert_eq!(iw, col_w);
        assert!((ih - col_w / 4.0).abs() < 0.01);
        assert_eq!(line_h(e, 2), LINE_H + ih + 2.0 * GAP);
        // A small image is not scaled up past its own size.
        let Look::Pixels(_, size) = look(e, 4) else {
            panic!("decoded")
        };
        let (iw, ih) = Look::Sized(size).fit(col_w, scale);
        assert_eq!((iw, ih), (30.0 / scale.max(1.0), 20.0 / scale.max(1.0)));
        assert_eq!(line_h(e, 4), LINE_H + ih + 2.0 * GAP);
        // An SVG in a link, at its CSS size.
        let Look::Pixels(_, size) = look(e, 6) else {
            panic!("decoded")
        };
        assert_eq!(Look::Sized(size).fit(col_w, scale), (60.0, 40.0));
        // Inline images are chips: their lines keep their height.
        assert!(e.block_image_at(8).is_none());
        assert_eq!(line_h(e, 8), LINE_H);
        assert_eq!(e.line_view(8).display, "text \u{25A3}inline here");
        // The image's syntax is hidden away from the caret, and shown on
        // its line.
        assert_eq!(e.line_view(2).display, "");
        let wide_h = line_h(e, 2);
        e.move_to(text.find("![wide").unwrap(), false, false);
        assert_eq!(e.line_view(2).display, "![wide](wide.png)");
        assert_eq!(line_h(e, 2), wide_h, "the caret moves nothing");
        // Reading Mode draws the images, and reveals no syntax.
        e.toggle_reading_mode();
        assert_eq!(e.line_view(2).display, "");
        assert_eq!(line_h(e, 2), wide_h);
        assert!(matches!(look(e, 6), Look::Pixels(..)));
        // Source Mode draws text alone.
        e.toggle_view_mode();
        assert!(e.block_image_at(2).is_none());
        assert_eq!(line_h(e, 2), LINE_H);
        e.toggle_view_mode();
        assert_eq!(line_h(e, 2), wide_h);
        // Drawing changed no byte (ADR-0002).
        assert_eq!(e.buffer.save_bytes(), text.as_bytes());
        assert!(!e.buffer.is_dirty());
    })
    .unwrap();
}

#[test]
fn fit_caps_height_and_sizes_placeholders() {
    let raster = |w, h| {
        Look::Sized(Size {
            w,
            h,
            vector: false,
        })
    };
    // 1x device pixels: a 2x display shows a 400 px image 200 wide.
    assert_eq!(raster(400, 100).fit(1000.0, 2.0), (200.0, 50.0));
    // Never taller than MAX_H.
    let (w, h) = raster(100, 4000).fit(1000.0, 1.0);
    assert_eq!(h, MAX_H);
    assert!((w - 20.0).abs() < 0.01);
    // Unknown sizes take a chip's height.
    for l in [Look::Loading, Look::Failed("x".into()), Look::Blocked] {
        assert_eq!(l.fit(1000.0, 1.0), (CHIP_W, CHIP_H));
        assert_eq!(l.fit(100.0, 1.0), (100.0, CHIP_H));
    }
}

#[gpui_kit::test]
fn a_broken_image_shows_an_error_chip(cx: &mut TestAppContext) {
    let s = setup(cx);
    std::fs::write(s.dir.path().join("junk.png"), b"not a png").unwrap();
    let text = "![a lost cat](missing.png)\n\n![](junk.png)\n\n![x](ftp://e.com/x.png)\n";
    let (w, mut vcx) = open(cx, &s, "doc.md", text, None);
    w.update(&mut vcx, |e, _, _| {
        assert!(matches!(look(e, 0), Look::Failed(w) if w == "not found"));
        assert!(matches!(look(e, 2), Look::Failed(w) if w == "not a supported image format"));
        assert!(matches!(look(e, 4), Look::Failed(_)));
        // Named by the alt text, else the file.
        let b = e.block_image_at(0).unwrap();
        assert_eq!(label(&b), "a lost cat");
        assert_eq!(label(&e.block_image_at(2).unwrap()), "junk.png");
        for l in [0, 2, 4] {
            assert_eq!(e.geometry().height(l), LINE_H + CHIP_H + 2.0 * GAP);
        }
        assert!(e.view.layout.as_ref().unwrap().remote_buttons.is_empty());
    })
    .unwrap();
}

const REMOTE: &str = "# Remote\n\n![far](https://example.com/far.png)\n";

#[gpui_kit::test]
fn nothing_is_fetched_before_consent(cx: &mut TestAppContext) {
    let s = setup(cx);
    let (w, mut vcx) = open(cx, &s, "doc.md", REMOTE, None);
    w.update(&mut vcx, |e, _, cx| {
        assert!(matches!(look(e, 2), Look::Blocked));
        assert!(e.remote_banner(cx).is_some());
        // Its placeholder is a button.
        assert_eq!(e.view.layout.as_ref().unwrap().remote_buttons.len(), 1);
    })
    .unwrap();
    // Editing, scrolling and painting again fetch nothing either.
    w.update(&mut vcx, |e, _, _| {
        e.move_to(0, false, false);
        e.insert("x", false);
    })
    .unwrap();
    settle(w, &mut vcx);
    assert_eq!(s.calls.load(Ordering::SeqCst), 0);
    assert!(!s.consent_path().exists(), "nothing written");
    // A click on the placeholder loads it, once.
    w.update(&mut vcx, |e, _, cx| {
        let b = e.view.layout.as_ref().unwrap().remote_buttons[0];
        assert!(e.remote_button_at(b.center()));
        e.allow_remote(None, cx);
    })
    .unwrap();
    settle(w, &mut vcx);
    assert_eq!(s.calls.load(Ordering::SeqCst), 1);
    w.update(&mut vcx, |e, _, cx| {
        assert!(matches!(look(e, 2), Look::Pixels(..)));
        assert!(e.remote_banner(cx).is_none());
        assert!(e.view.layout.as_ref().unwrap().remote_buttons.is_empty());
    })
    .unwrap();
}

/// Split panes: allowing or blocking remote images changes how every view
/// of the Document draws, so no view keeps its painted layout for clicks.
#[gpui_kit::test]
fn consent_drops_every_views_layout(cx: &mut TestAppContext) {
    let s = setup(cx);
    let (w, mut vcx) = open(cx, &s, "doc.md", REMOTE, None);
    let other = w
        .update(&mut vcx, |e, window, cx| e.add_view(window, cx))
        .unwrap();
    for allow in [true, false] {
        settle(w, &mut vcx);
        w.update(&mut vcx, |e, _, cx| {
            // The other view as painted.
            let painted = e.view.layout.take();
            assert!(painted.is_some());
            e.with_view(other, |e| e.view.layout = painted);
            if allow {
                e.allow_remote(None, cx);
            } else {
                e.block_remote(cx);
            }
            assert_eq!(e.with_view(other, |e| e.view.layout.is_none()), Some(true));
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn once_lasts_for_the_document_and_always_is_kept(cx: &mut TestAppContext) {
    let s = setup(cx);
    let blocked = |w: WindowHandle<Editor>, vcx: &mut VisualTestContext| {
        w.update(vcx, |e, _, _| matches!(look(e, 2), Look::Blocked))
            .unwrap()
    };
    // Once: this Document only, and nothing is written.
    let (w, mut vcx) = open(cx, &s, "a.md", REMOTE, None);
    w.update(&mut vcx, |e, _, cx| e.allow_remote(None, cx))
        .unwrap();
    settle(w, &mut vcx);
    assert!(!blocked(w, &mut vcx));
    assert!(!s.consent_path().exists());
    let (w, mut vcx) = open(cx, &s, "a.md", REMOTE, None);
    assert!(blocked(w, &mut vcx), "a new Editor asks again");
    // Always for this file: kept on disk, for this file only.
    w.update(&mut vcx, |e, _, cx| {
        let doc = std::fs::canonicalize(e.path.clone().unwrap()).unwrap();
        e.allow_remote(Some(Scope::File(doc)), cx);
    })
    .unwrap();
    let (w, mut vcx) = open(cx, &s, "a.md", REMOTE, None);
    assert!(!blocked(w, &mut vcx));
    let (w, mut vcx) = open(cx, &s, "b.md", REMOTE, None);
    assert!(blocked(w, &mut vcx));
    let (kept, _) = ConsentStore::load(s.consent_path());
    let a = std::fs::canonicalize(s.dir.path().join("a.md")).unwrap();
    assert!(kept.allows(Some(&a), None));
    // Always for this Folder: every Document in it.
    let folder = s.dir.path().join("f");
    let (w, mut vcx) = open(cx, &s, "f/c.md", REMOTE, Some(&folder));
    assert!(blocked(w, &mut vcx));
    w.update(&mut vcx, |e, _, cx| {
        let f = e.images.folder.clone().unwrap();
        e.allow_remote(Some(Scope::Folder(f)), cx);
    })
    .unwrap();
    let (w, mut vcx) = open(cx, &s, "f/deep/d.md", REMOTE, Some(&folder));
    assert!(!blocked(w, &mut vcx));
    let (w, mut vcx) = open(cx, &s, "b.md", REMOTE, None);
    assert!(blocked(w, &mut vcx));
    // Always: everywhere.
    w.update(&mut vcx, |e, _, cx| e.allow_remote(Some(Scope::Global), cx))
        .unwrap();
    let (w, mut vcx) = open(cx, &s, "g.md", REMOTE, None);
    assert!(!blocked(w, &mut vcx));
    let (kept, _) = ConsentStore::load(s.consent_path());
    assert!(kept.allows(None, None));
}

/// Block Remote Images takes back the answers that cover the Document,
/// and leaves the others.
#[gpui_kit::test]
fn blocking_again_takes_back_the_answers(cx: &mut TestAppContext) {
    let s = setup(cx);
    let blocked = |w: WindowHandle<Editor>, vcx: &mut VisualTestContext| {
        w.update(vcx, |e, _, _| matches!(look(e, 2), Look::Blocked))
            .unwrap()
    };
    let folder = s.dir.path().join("f");
    let (w, mut vcx) = open(cx, &s, "f/a.md", REMOTE, Some(&folder));
    let other = std::fs::canonicalize(s.dir.path()).unwrap().join("b.md");
    w.update(&mut vcx, |e, _, cx| {
        let f = e.images.folder.clone().unwrap();
        e.allow_remote(Some(Scope::Folder(f)), cx);
        e.allow_remote(Some(Scope::File(other.clone())), cx);
    })
    .unwrap();
    settle(w, &mut vcx);
    assert!(!blocked(w, &mut vcx));
    // The action, as the Command Palette dispatches it.
    w.update(&mut vcx, |e, window, cx| window.focus(&e.view.focus, cx))
        .unwrap();
    vcx.dispatch_action(super::BlockRemoteImages);
    settle(w, &mut vcx);
    assert!(blocked(w, &mut vcx));
    w.update(&mut vcx, |e, _, cx| {
        assert!(e.remote_banner(cx).is_some());
        let status = e.status.text().map(str::to_owned).unwrap();
        assert!(
            status.contains("no longer always allowed for the Folder"),
            "{status}"
        );
    })
    .unwrap();
    let (kept, _) = ConsentStore::load(s.consent_path());
    let a = std::fs::canonicalize(s.dir.path().join("f/a.md")).unwrap();
    assert!(!kept.allows(Some(&a), None));
    assert!(
        kept.allows(Some(&other), None),
        "another file's answer stays"
    );
    // A new Editor for the Document asks again.
    let (w, mut vcx) = open(cx, &s, "f/a.md", REMOTE, Some(&folder));
    assert!(blocked(w, &mut vcx));
}

/// An "always" answer given in one Document is taken back there by Block
/// Remote Images from another it covers: it was not also a "once" answer.
#[gpui_kit::test]
fn a_kept_answer_taken_back_elsewhere_blocks_here_too(cx: &mut TestAppContext) {
    let s = setup(cx);
    let blocked = |w: WindowHandle<Editor>, vcx: &mut VisualTestContext| {
        w.update(vcx, |e, _, _| matches!(look(e, 2), Look::Blocked))
            .unwrap()
    };
    let folder = s.dir.path().join("f");
    let (a, mut acx) = open(cx, &s, "f/a.md", REMOTE, Some(&folder));
    a.update(&mut acx, |e, _, cx| {
        let f = e.images.folder.clone().unwrap();
        e.allow_remote(Some(Scope::Folder(f)), cx);
        assert!(!e.images.once);
    })
    .unwrap();
    for scope in [None, Some(Scope::Global)] {
        let (b, mut bcx) = open(cx, &s, "f/b.md", REMOTE, Some(&folder));
        assert!(!blocked(b, &mut bcx));
        b.update(&mut bcx, |e, _, cx| assert!(e.block_remote(cx)))
            .unwrap();
        settle(a, &mut acx);
        assert!(blocked(a, &mut acx), "taken back in a.md too");
        // Allowed again, for the next round.
        a.update(&mut acx, |e, _, cx| {
            let f = e.images.folder.clone().unwrap();
            e.allow_remote(scope.clone().or(Some(Scope::Folder(f))), cx);
        })
        .unwrap();
    }
    // A "once" answer stays with its Document.
    a.update(&mut acx, |e, _, cx| {
        e.allow_remote(None, cx);
        assert!(e.images.once);
    })
    .unwrap();
}

/// When taking the answers back cannot be saved, the status bar says
/// remote images are blocked until the Document closes: so they are, in
/// that Document, though the kept answer stands.
#[gpui_kit::test]
fn a_block_that_cannot_be_saved_still_blocks_the_document(cx: &mut TestAppContext) {
    let s = setup(cx);
    let blocked = |w: WindowHandle<Editor>, vcx: &mut VisualTestContext| {
        w.update(vcx, |e, _, _| matches!(look(e, 2), Look::Blocked))
            .unwrap()
    };
    let (w, mut vcx) = open(cx, &s, "a.md", REMOTE, None);
    w.update(&mut vcx, |e, _, cx| e.allow_remote(Some(Scope::Global), cx))
        .unwrap();
    settle(w, &mut vcx);
    assert!(!blocked(w, &mut vcx));
    // The file's place is taken by a directory that is not empty.
    let path = s.consent_path();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("x"), "").unwrap();
    w.update(&mut vcx, |e, _, cx| {
        assert!(e.block_remote(cx));
        let status = e.status.text().map(str::to_owned).unwrap();
        assert!(
            status.contains("blocked until this Document closes"),
            "{status}"
        );
        assert!(!e.remote_consented(cx));
        assert!(e.remote_banner(cx).is_some());
    })
    .unwrap();
    settle(w, &mut vcx);
    assert!(blocked(w, &mut vcx), "blocked, as the status bar says");
    // Another Document still follows the kept answer.
    let (w2, mut vcx2) = open(cx, &s, "b.md", REMOTE, None);
    assert!(!blocked(w2, &mut vcx2));
    // An answer from the banner lifts the block.
    w.update(&mut vcx, |e, _, cx| e.allow_remote(None, cx))
        .unwrap();
    settle(w, &mut vcx);
    assert!(!blocked(w, &mut vcx));
}

#[gpui_kit::test]
fn an_image_is_an_image_node_named_by_its_alt_text(cx: &mut TestAppContext) {
    use markaround_syntax::tree::NodeKind;
    let s = setup(cx);
    let text = "![a red square](sq.png)\n\nsee ![cat](c.png) here\n";
    let (w, mut vcx) = open(cx, &s, "doc.md", text, None);
    w.update(&mut vcx, |e, _, _| {
        let tree = e.a11y_tree();
        let images: Vec<_> = tree
            .blocks
            .iter()
            .filter(|n| n.kind == NodeKind::Image)
            .collect();
        assert_eq!(images.len(), 2);
        // Inside its paragraph, among the blocks: never in the text runs.
        for n in &images {
            let p = n.parent.expect("in a paragraph");
            assert_eq!(tree.blocks[p].kind, NodeKind::Paragraph);
        }
        let node = crate::a11y::block_node(images[0]);
        assert_eq!(node.role(), gpui_kit::accesskit::Role::Image);
        assert_eq!(node.label(), Some("a red square"));
        assert_eq!(crate::a11y::block_node(images[1]).label(), Some("cat"));
    })
    .unwrap();
}

/// A decoder that panics fails its image; the others still load.
#[gpui_kit::test]
fn a_decoder_that_panics_fails_its_image_only(cx: &mut TestAppContext) {
    struct Panics;
    impl Fetch for Panics {
        fn get(&self, url: &str) -> Result<Vec<u8>, String> {
            assert!(!super::contained(), "it holds connections");
            Ok(if url.ends_with("good.png") {
                png(4, 4)
            } else {
                PANICS.to_vec()
            })
        }
    }
    let d = tempfile::tempdir().unwrap();
    let disk = DiskCache::new(d.path().join("cache"), 1 << 20);
    let (consent, _) = ConsentStore::load(d.path().join("consent"));
    let store = cx.update(|cx| ImageStore::install(disk, Arc::new(Panics), consent, cx));
    // More than decode at once: a panic gives its turn back.
    let bad: Vec<_> = (0..5)
        .map(|i| ImageSource::Remote(format!("https://e.com/{i}.png")))
        .collect();
    let good = ImageSource::Remote("https://e.com/good.png".into());
    for src in bad.iter().chain([&good]) {
        store.status(src, true);
    }
    cx.run_until_parked();
    for src in &bad {
        assert!(matches!(store.status(src, true), Status::Failed(why) if why.contains("decoder")));
    }
    assert!(matches!(store.status(&good, true), Status::Ready { .. }));
}
