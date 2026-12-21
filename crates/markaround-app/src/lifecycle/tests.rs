//! Tests of a Document's life beside its file.

use super::{CloseEvent, External};
use crate::Editor;
use gpui_kit::{Context, TestAppContext, Window, WindowHandle};
use std::fs;
use std::path::{Path, PathBuf};

/// A file not created yet: `..` after a link is the link target's
/// parent, as the OS will resolve it, and `..` after a missing
/// directory just drops it. (Greptile: folding `..` first keyed
/// `link/../new.md` beside the link, opening one file twice.)
#[cfg(unix)]
#[test]
fn a_new_files_path_resolves_links_before_dot_dot() {
    use super::canonical_path;
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("b/sub")).unwrap();
    fs::create_dir(root.join("a")).unwrap();
    std::os::unix::fs::symlink(root.join("b/sub"), root.join("a/link")).unwrap();
    assert_eq!(
        canonical_path(&root.join("a/link/../new.md")),
        root.join("b/new.md")
    );
    assert_eq!(
        canonical_path(&root.join("a/nope/../new.md")),
        root.join("a/new.md")
    );
    assert_eq!(
        canonical_path(&root.join("a/nope/../link/new.md")),
        root.join("b/sub/new.md")
    );
    assert_eq!(canonical_path(&root.join("a/link")), root.join("b/sub"));
}

struct Doc {
    _dir: tempfile::TempDir,
    path: PathBuf,
    w: WindowHandle<Editor>,
}

fn open(cx: &mut TestAppContext, bytes: &[u8]) -> Doc {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("doc.md");
    fs::write(&path, bytes).unwrap();
    let p = path.clone();
    let w = cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()));
    Doc { _dir: dir, path, w }
}

/// An Untitled Document has one name everywhere it is shown: its tab,
/// the window title and the status bar.
#[gpui_kit::test]
fn an_untitled_document_has_one_name(cx: &mut TestAppContext) {
    let w = cx.add_window(|_, cx| Editor::open(None, cx.focus_handle()));
    w.update(cx, |e, _, _| {
        assert_eq!(e.file_name(), "Untitled.md");
        assert_eq!(e.window_title(), super::title("Untitled.md", false));
        assert_eq!(e.status_path(), "Untitled.md");
    })
    .unwrap();
}

/// Issue #154: Mac apps leave their own name out of the title, and show
/// unsaved changes in the close button.
#[test]
fn window_titles_follow_the_platform() {
    let shown = [super::title("a.md", false), super::title("a.md", true)];
    if cfg!(target_os = "macos") {
        assert_eq!(shown, ["a.md", "a.md"]);
    } else {
        assert_eq!(shown, ["a.md — MarkAround", "a.md • — MarkAround"]);
    }
}

/// The window title names the file, never its folders; the status bar
/// shows the path relative to the window's Folder (issue #66).
#[gpui_kit::test]
fn the_title_names_the_file_and_the_status_bar_its_folder_path(cx: &mut TestAppContext) {
    let d = open(cx, b"x");
    with(cx, &d, |e, _, _| {
        assert_eq!(e.file_name(), "doc.md");
        assert_eq!(e.window_title(), super::title("doc.md", false));
        type_at_end(e, "y");
        assert_eq!(e.window_title(), super::title("doc.md", true));
        let folder = fs::canonicalize(d.path.parent().unwrap()).unwrap();
        e.images.folder = Some(folder.join("nope"));
        assert!(e.status_path().ends_with("doc.md"));
        assert_ne!(e.status_path(), "doc.md");
        e.images.folder = Some(folder);
        assert_eq!(e.status_path(), "doc.md");
    });
}

/// Neon: a link retargeted to another file, then reloaded, kept the
/// canonical path of the old one (remote image consent, the status
/// bar). So did a deleted file that comes back as a link.
#[cfg(unix)]
#[gpui_kit::test]
fn a_retargeted_link_is_canonicalized_anew(cx: &mut TestAppContext) {
    use std::os::unix::fs::symlink;
    let d = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(d.path()).unwrap();
    fs::create_dir(root.join("a")).unwrap();
    fs::create_dir(root.join("b")).unwrap();
    fs::write(root.join("a/x.md"), b"a").unwrap();
    // Lengths differ, so the stamps do however coarse the clock.
    fs::write(root.join("b/x.md"), b"bb").unwrap();
    let link = root.join("doc.md");
    symlink(root.join("a/x.md"), &link).unwrap();
    let p = link.clone();
    let w = cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()));
    let retarget = |to: &str| {
        fs::remove_file(&link).unwrap();
        symlink(root.join(to), &link).unwrap();
    };
    w.update(cx, |e, _, _| {
        assert_eq!(e.canonical_path(), Some(root.join("a/x.md")));
        // Retargeted: the reload follows it.
        retarget("b/x.md");
        assert!(e.check_disk());
        assert_eq!(e.buffer.text(), "bb");
        assert_eq!(e.canonical_path(), Some(root.join("b/x.md")));
        // Deleted, then back as a link to a file with the same text.
        fs::remove_file(&link).unwrap();
        assert!(e.check_disk());
        fs::write(root.join("a/x.md"), b"bb").unwrap();
        symlink(root.join("a/x.md"), &link).unwrap();
        e.check_disk();
        assert_eq!(e.canonical_path(), Some(root.join("a/x.md")));
    })
    .unwrap();
}

/// Neon: the status path is drawn every frame, so it is kept until
/// the path or the Folder changes, not worked out again each time.
#[gpui_kit::test]
fn the_status_path_is_kept_until_its_inputs_change(cx: &mut TestAppContext) {
    let d = open(cx, b"x");
    with(cx, &d, |e, _, _| {
        let folder = fs::canonicalize(d.path.parent().unwrap()).unwrap();
        e.images.folder = Some(folder.clone());
        assert_eq!(e.status_path(), "doc.md");
        // Kept: a stand-in left in the cache is what comes back.
        let kept = e.images.status_path.as_mut().unwrap();
        kept.2 = "kept".into();
        assert_eq!(e.status_path(), "kept");
        // A new Folder, or a dropped canonical path, works it out anew.
        e.images.folder = Some(folder.join("nope"));
        assert_ne!(e.status_path(), "kept");
        e.images.folder = Some(folder);
        assert_eq!(e.status_path(), "doc.md");
        e.images.status_path.as_mut().unwrap().2 = "kept".into();
        e.images.forget_canon();
        assert_eq!(e.status_path(), "doc.md");
    });
}

/// Greptile: a closed window's title is not kept for the app's life.
#[gpui_kit::test]
fn closed_windows_leave_no_title_behind(cx: &mut TestAppContext) {
    let a = cx.add_window(|_, cx| Editor::open(None, cx.focus_handle()));
    let b = cx.add_window(|_, cx| Editor::open(None, cx.focus_handle()));
    let count = |cx: &mut TestAppContext| {
        cx.update(|cx| cx.default_global::<crate::WindowTitles>().0.len())
    };
    a.update(cx, |_, window, cx| crate::title_window(window, "a", cx))
        .unwrap();
    b.update(cx, |_, window, cx| crate::title_window(window, "b", cx))
        .unwrap();
    assert_eq!(count(cx), 2);
    a.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
    b.update(cx, |_, window, cx| crate::title_window(window, "b2", cx))
        .unwrap();
    assert_eq!(count(cx), 1);
}

/// Greptile: the kept status path always equals the one worked out
/// from scratch, whatever the order the path, the Folder and the
/// canonical path change in.
#[gpui_kit::test]
fn the_kept_status_path_matches_a_fresh_one(cx: &mut TestAppContext) {
    use proptest::prelude::*;
    use proptest::test_runner::{Config, TestRunner};
    #[derive(Clone, Debug)]
    enum Op {
        Path(usize),
        Folder(usize),
        Forget,
    }
    let d = open(cx, b"x");
    let root = fs::canonicalize(d.path.parent().unwrap()).unwrap();
    for sub in ["a", "b"] {
        fs::create_dir(root.join(sub)).unwrap();
        fs::write(root.join(sub).join("y.md"), b"y").unwrap();
    }
    let paths: Vec<Option<PathBuf>> = vec![
        None,
        Some(root.join("doc.md")),
        Some(root.join("a/y.md")),
        Some(root.join("a/../b/y.md")),
        Some(root.join("b/new.md")),
    ];
    let folders: Vec<Option<PathBuf>> = vec![
        None,
        Some(root.clone()),
        Some(root.join("a")),
        Some(root.join("b")),
    ];
    let op = prop_oneof![
        (0..paths.len()).prop_map(Op::Path),
        (0..folders.len()).prop_map(Op::Folder),
        Just(Op::Forget),
    ];
    let mut runner = TestRunner::new(Config::with_cases(64));
    with(cx, &d, |e, _, _| {
        let e = std::cell::RefCell::new(e);
        runner
            .run(&proptest::collection::vec(op, 1..24), |ops| {
                let mut e = e.borrow_mut();
                for op in ops {
                    match op {
                        Op::Path(i) => e.path = paths[i].clone(),
                        Op::Folder(i) => e.images.folder = folders[i].clone(),
                        Op::Forget => e.images.forget_canon(),
                    }
                    let kept = e.status_path();
                    let fresh: String = match &e.path {
                        Some(p) => super::status_path(
                            p,
                            &super::canonical_path(p),
                            e.images.folder.as_deref(),
                            super::homes(),
                            std::path::MAIN_SEPARATOR,
                        ),
                        None => e.file_name(),
                    };
                    prop_assert_eq!(kept.to_string(), fresh);
                }
                Ok(())
            })
            .unwrap();
    });
}

#[test]
fn status_paths_leave_out_the_folder_and_home() {
    use super::status_path;
    use std::path::{Path, PathBuf};
    let p = Path::new("/home/ann/notes/sub/a.md");
    let folder = Path::new("/home/ann/notes");
    let home = [PathBuf::from("/home/ann")];
    // Inside the Folder: relative to it.
    assert_eq!(status_path(p, p, Some(folder), &home, '/'), "sub/a.md");
    // A Loose Document under home, or one outside the Folder.
    assert_eq!(status_path(p, p, None, &home, '/'), "~/notes/sub/a.md");
    let other = Path::new("/home/ann/work");
    assert_eq!(
        status_path(p, p, Some(other), &home, '/'),
        "~/notes/sub/a.md"
    );
    // A sibling whose name starts with the Folder's is not inside it.
    let q = Path::new("/home/ann/notes2/a.md");
    assert_eq!(status_path(q, q, Some(folder), &home, '/'), "~/notes2/a.md");
    // Outside home, or no home known: in full.
    let tmp = Path::new("/tmp/a.md");
    assert_eq!(status_path(tmp, tmp, None, &home, '/'), "/tmp/a.md");
    assert_eq!(
        status_path(p, p, None, &[], '/'),
        "/home/ann/notes/sub/a.md"
    );
    // Windows joins with backslashes: `~\Documents\x.md`.
    let w = Path::new("/home/ann/Documents/x.md");
    assert_eq!(status_path(w, w, None, &home, '\\'), "~\\Documents\\x.md");
    assert_eq!(status_path(p, p, Some(folder), &[], '\\'), "sub\\a.md");
}

/// Neon: `strip_prefix` is lexical, so a path that steps out of the
/// Folder or home with `..` was shown as `../other/b.md`. Such a path,
/// or a relative one, is shown by its canonical form.
#[test]
fn status_paths_never_step_out_with_dot_dot() {
    use super::status_path;
    use std::path::{Path, PathBuf};
    let folder = Path::new("/home/ann/notes");
    let home = [PathBuf::from("/home/ann")];
    // A followed link `../other/b.md` from the Folder.
    let raw = Path::new("/home/ann/notes/../other/b.md");
    let canon = Path::new("/home/ann/other/b.md");
    let s = status_path(raw, canon, Some(folder), &home, '/');
    assert_eq!(s, "~/other/b.md");
    // Out of home altogether.
    let raw = Path::new("/home/ann/notes/../../../tmp/x.md");
    let canon = Path::new("/tmp/x.md");
    assert_eq!(status_path(raw, canon, None, &home, '/'), "/tmp/x.md");
    // The Folder's own path is not inside it.
    assert_eq!(
        status_path(folder, folder, Some(folder), &[], '/'),
        "/home/ann/notes"
    );
    // A Loose Document opened as `a.md` shows where it is.
    let canon = Path::new("/home/ann/a.md");
    let s = status_path(Path::new("a.md"), canon, None, &home, '/');
    assert_eq!(s, "~/a.md");
    let s = status_path(Path::new("./a.md"), canon, None, &[], '/');
    assert_eq!(s, "/home/ann/a.md");
}

/// Real Windows paths, drive letters and all.
#[cfg(windows)]
#[test]
fn status_paths_on_windows() {
    use super::status_path;
    use std::path::{Path, PathBuf};
    let home = [PathBuf::from(r"C:\Users\ann")];
    let p = Path::new(r"C:\Users\ann\Documents\x.md");
    assert_eq!(status_path(p, p, None, &home, '\\'), r"~\Documents\x.md");
    let folder = Path::new(r"C:\Users\ann\Documents");
    assert_eq!(status_path(p, p, Some(folder), &home, '\\'), "x.md");
    let d = Path::new(r"D:\x.md");
    assert_eq!(status_path(d, d, None, &home, '\\'), r"D:\x.md");
    // Neon: a Folder's Documents carry its canonical, verbatim path.
    let v = Path::new(r"\\?\C:\Users\ann\Documents\x.md");
    assert_eq!(status_path(v, v, None, &home, '\\'), r"~\Documents\x.md");
    let vf = Path::new(r"\\?\C:\Users\ann\Documents");
    assert_eq!(status_path(v, v, Some(vf), &home, '\\'), "x.md");
    let u = Path::new(r"\\?\UNC\srv\share\x.md");
    assert_eq!(status_path(u, u, None, &home, '\\'), r"\\srv\share\x.md");
}

/// Neon: canonical paths on Windows carry a verbatim prefix, which the
/// status bar must neither show nor let stop a home or Folder matching.
#[test]
fn verbatim_prefixes_are_left_out() {
    use super::{plain, unverbatim};
    let long = format!(r"\\?\C:\{}", "x".repeat(300));
    assert_eq!(plain(Path::new(&long)), Path::new(&long));
    let short = plain(Path::new(r"\\?\C:\a.md"));
    assert_eq!(short, Path::new(r"C:\a.md"));
    use std::path::Path;
    let u = |s: &str| unverbatim(Path::new(s)).to_string_lossy().into_owned();
    assert_eq!(u(r"\\?\C:\Users\ann"), r"C:\Users\ann");
    assert_eq!(u(r"\\?\c:"), r"c:");
    assert_eq!(u(r"\\?\UNC\srv\share\x.md"), r"\\srv\share\x.md");
    // Not a drive: left as it is.
    assert_eq!(u(r"\\?\Volume{1}\x.md"), r"\\?\Volume{1}\x.md");
    assert_eq!(u("/home/ann/a.md"), "/home/ann/a.md");
    assert_eq!(u(r"C:\x.md"), r"C:\x.md");
}

/// Neon: a linked home (or, on Windows, one spelt in another case) does
/// not prefix canonical paths; its canonical form is compared too.
#[test]
fn a_linked_home_still_shortens_to_a_tilde() {
    use super::status_path;
    use std::path::{Path, PathBuf};
    let homes = [PathBuf::from("/home/ann"), PathBuf::from("/data/ann")];
    let canon = Path::new("/data/ann/notes/a.md");
    assert_eq!(status_path(canon, canon, None, &homes, '/'), "~/notes/a.md");
    // Opened through the link: shown as opened.
    let raw = Path::new("/home/ann/notes/a.md");
    assert_eq!(status_path(raw, canon, None, &homes, '/'), "~/notes/a.md");
    // A link elsewhere into home: the canonical path still matches.
    let raw = Path::new("/mnt/link/a.md");
    assert_eq!(status_path(raw, canon, None, &homes, '/'), "~/notes/a.md");
}

fn with<R>(
    cx: &mut TestAppContext,
    d: &Doc,
    f: impl FnOnce(&mut Editor, &mut Window, &mut Context<Editor>) -> R,
) -> R {
    d.w.update(cx, f).unwrap()
}

/// Record the Editor's close events.
fn close_log(
    cx: &mut TestAppContext,
    w: WindowHandle<Editor>,
) -> std::rc::Rc<std::cell::RefCell<Vec<CloseEvent>>> {
    let log = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let ent = w.update(cx, |_, _, cx| cx.entity()).unwrap();
    let l = log.clone();
    cx.update(|cx| {
        cx.subscribe(&ent, move |_, ev: &CloseEvent, _| l.borrow_mut().push(*ev))
            .detach()
    });
    log
}

fn type_at_end(e: &mut Editor, s: &str) {
    let end = e.buffer.len_bytes();
    e.move_to(end, false, false);
    e.insert(s, true);
}

#[gpui_kit::test]
fn clean_document_follows_the_file_as_one_undo_step(cx: &mut TestAppContext) {
    let d = open(cx, b"# Title\n\nbody\n");
    with(cx, &d, |e, _, _| {
        e.move_to(10, false, false); // in "body"
        fs::write(&d.path, b"# New title\n\nbody\n").unwrap();
        assert!(e.check_disk());
        assert_eq!(e.buffer.text(), "# New title\n\nbody\n");
        assert!(!e.buffer.is_dirty());
        assert_eq!(e.external, None);
        assert_eq!(e.view.caret, 14, "the caret stays in \"body\"");
        assert!(!e.check_disk(), "an unchanged file is not re-read");
        e.undo();
        assert_eq!(e.buffer.text(), "# Title\n\nbody\n");
        assert!(e.buffer.is_dirty());
    });
}

#[gpui_kit::test]
fn dirty_document_gets_the_banner_and_save_is_refused(cx: &mut TestAppContext) {
    let d = open(cx, b"base\n");
    with(cx, &d, |e, _, cx| {
        type_at_end(e, "mine\n");
        fs::write(&d.path, b"theirs, longer\n").unwrap();
        assert!(e.check_disk());
        assert_eq!(e.buffer.text(), "base\nmine\n");
        assert!(matches!(e.external, Some(External::Changed(_))));
        e.save(cx);
        assert_eq!(fs::read(&d.path).unwrap(), b"theirs, longer\n");
        assert!(e.buffer.is_dirty());
        // Keep mine: the next save replaces the file.
        e.keep_mine();
        assert_eq!(e.external, None);
        e.save(cx);
        assert_eq!(fs::read(&d.path).unwrap(), b"base\nmine\n");
        assert!(!e.buffer.is_dirty());
    });
}

#[gpui_kit::test]
fn save_notices_a_change_the_poll_has_not_seen(cx: &mut TestAppContext) {
    let d = open(cx, b"base\n");
    with(cx, &d, |e, _, cx| {
        type_at_end(e, "mine\n");
        fs::write(&d.path, b"theirs\n").unwrap();
        e.save(cx);
        assert_eq!(fs::read(&d.path).unwrap(), b"theirs\n");
        assert!(e.external.is_some());
        assert!(e.status.get().is_some());
    });
}

#[gpui_kit::test]
fn reload_takes_the_file_and_undo_gives_mine_back(cx: &mut TestAppContext) {
    let d = open(cx, b"base\n");
    with(cx, &d, |e, _, cx| {
        type_at_end(e, "mine\n");
        fs::write(&d.path, b"theirs, longer\n").unwrap();
        e.check_disk();
        e.reload();
        assert_eq!(e.buffer.text(), "theirs, longer\n");
        assert!(!e.buffer.is_dirty());
        assert_eq!(e.external, None);
        e.undo();
        assert_eq!(e.buffer.text(), "base\nmine\n");
        // Mine no longer matches the file, so it is Dirty, and saving
        // replaces the file that was reloaded.
        assert!(e.buffer.is_dirty());
        e.save(cx);
        assert_eq!(fs::read(&d.path).unwrap(), b"base\nmine\n");
    });
}

#[gpui_kit::test]
fn keep_mine_stays_dirty_even_after_undo(cx: &mut TestAppContext) {
    let d = open(cx, b"base\n");
    with(cx, &d, |e, _, _| {
        type_at_end(e, "x");
        fs::write(&d.path, b"theirs, longer\n").unwrap();
        e.check_disk();
        e.keep_mine();
        e.undo();
        assert_eq!(e.buffer.text(), "base\n");
        assert!(e.buffer.is_dirty(), "\"base\" is no longer on disk");
    });
}

#[gpui_kit::test]
fn touching_the_file_without_changing_it_is_ignored(cx: &mut TestAppContext) {
    let d = open(cx, b"same\n");
    with(cx, &d, |e, _, _| {
        type_at_end(e, "x");
        fs::write(&d.path, b"same\n").unwrap();
        e.disk = None; // as if the mtime moved
        e.check_disk();
        assert_eq!(e.external, None);
        assert!(e.disk.is_some());
    });
}

#[gpui_kit::test]
fn deleted_file_makes_the_document_dirty_and_save_recreates_it(cx: &mut TestAppContext) {
    let d = open(cx, b"keep me\n");
    with(cx, &d, |e, _, cx| {
        fs::remove_file(&d.path).unwrap();
        assert!(e.check_disk());
        assert_eq!(e.external, Some(External::Deleted));
        assert!(e.buffer.is_dirty());
        assert!(!e.check_disk(), "reported once");
        e.save(cx);
        assert_eq!(fs::read(&d.path).unwrap(), b"keep me\n");
        assert_eq!(e.external, None);
        assert!(!e.buffer.is_dirty());
    });
}

#[gpui_kit::test]
fn read_only_document_becomes_editable_when_the_file_does(cx: &mut TestAppContext) {
    let d = open(cx, b"\xFFbad");
    with(cx, &d, |e, _, _| {
        assert!(e.read_only.is_some());
        fs::write(&d.path, b"good text").unwrap();
        e.check_disk();
        assert_eq!(e.read_only, None);
        assert_eq!(e.buffer.save_bytes(), b"good text");
        assert!(!e.buffer.is_dirty());
        // And a reload that turns it back into bytes that aren't UTF-8.
        fs::write(&d.path, b"\xFFworse!").unwrap();
        e.check_disk();
        assert!(e.read_only.is_some());
        assert!(!e.buffer.is_dirty());
    });
}

/// Split panes: a reload into bytes that are not UTF-8 shows every
/// view of the Document in Source Mode, not only the focused one.
#[gpui_kit::test]
fn a_reload_to_read_only_puts_every_view_in_source_mode(cx: &mut TestAppContext) {
    use crate::live::ViewMode;
    let d = open(cx, b"# Title\n\n| a | b |\n|---|---|\n");
    with(cx, &d, |e, window, cx| {
        let other = e.add_view(window, cx);
        assert_eq!(e.with_view(other, |e| e.view.mode), Some(ViewMode::Live));
        fs::write(&d.path, b"\xFFbad").unwrap();
        e.check_disk();
        assert!(e.read_only.is_some());
        assert_eq!(e.view.mode, ViewMode::Source);
        let theirs = e.with_view(other, |e| (e.view.mode, e.view.layout.is_none()));
        assert_eq!(theirs, Some((ViewMode::Source, true)));
        assert!(!e.any_view_rendered());
    });
}

/// A reload that brings a fence in or takes it out is noticed by
/// Source Mode.
#[gpui_kit::test]
fn a_reload_adding_or_removing_a_fence_is_noticed_in_source_mode(cx: &mut TestAppContext) {
    let d = open(cx, b"Text\n");
    with(cx, &d, |e, _, _| {
        e.set_view_mode(crate::live::ViewMode::Source);
        assert!(!e.caret_in_fenced_code());
        fs::write(&d.path, b"Text\n\n```rust\nlet a = 1;\n```\n").unwrap();
        e.check_disk();
        e.move_to(15, false, false);
        assert!(e.caret_in_fenced_code(), "a fence came");
        fs::write(&d.path, b"Text\n\nlet a = 1;\n").unwrap();
        e.check_disk();
        assert!(!e.caret_in_fenced_code(), "the fence went");
    });
}

#[gpui_kit::test]
fn crlf_reload_keeps_the_caret_off_a_split_line_ending(cx: &mut TestAppContext) {
    let d = open(cx, b"a\r\nb");
    with(cx, &d, |e, _, _| {
        e.move_to(4, false, false);
        fs::write(&d.path, b"a\r").unwrap();
        e.check_disk();
        assert!(e.buffer.is_caret_boundary(e.view.caret));
        assert!(e.view.caret <= e.buffer.len_bytes());
    });
}

#[gpui_kit::test]
fn a_reload_settles_the_caret_into_a_table_cell(cx: &mut TestAppContext) {
    let d = open(cx, b"x\n");
    with(cx, &d, |e, _, _| {
        assert_eq!(e.view.caret, 0);
        fs::write(&d.path, b"| a | b |\n|---|---|\n").unwrap();
        assert!(e.check_disk());
        assert_eq!(
            (e.view.anchor, e.view.caret),
            (2, 2),
            "off the leading pipe"
        );
    });
}

#[gpui_kit::test]
fn closing_a_clean_document_does_not_ask(cx: &mut TestAppContext) {
    let d = open(cx, b"x");
    let log = close_log(cx, d.w);
    with(cx, &d, |e, win, cx| e.request_close(win, cx));
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    assert_eq!(*log.borrow(), [CloseEvent::Closed]);
}

#[gpui_kit::test]
fn closing_a_dirty_document_asks_and_cancel_keeps_it(cx: &mut TestAppContext) {
    let d = open(cx, b"x");
    let log = close_log(cx, d.w);
    with(cx, &d, |e, win, cx| {
        type_at_end(e, "y");
        e.request_close(win, cx)
    });
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    assert!(log.borrow().is_empty());
    // A second close request while asking doesn't stack prompts.
    with(cx, &d, |e, win, cx| e.request_close(win, cx));
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(*log.borrow(), [CloseEvent::Kept]);
    with(cx, &d, |e, _, _| {
        assert!(!e.closing);
        assert!(e.buffer.is_dirty());
    });
    assert_eq!(fs::read(&d.path).unwrap(), b"x");
}

#[gpui_kit::test]
fn close_and_save_writes_then_closes(cx: &mut TestAppContext) {
    let d = open(cx, b"x");
    let log = close_log(cx, d.w);
    with(cx, &d, |e, win, cx| {
        type_at_end(e, "y");
        e.request_close(win, cx)
    });
    cx.simulate_prompt_answer("Save");
    cx.run_until_parked();
    assert_eq!(fs::read(&d.path).unwrap(), b"xy");
    assert_eq!(*log.borrow(), [CloseEvent::Closed]);
}

#[gpui_kit::test]
fn close_without_saving_discards_the_journal(cx: &mut TestAppContext) {
    let d = open(cx, b"x");
    let log = close_log(cx, d.w);
    let journal = with(cx, &d, |e, win, cx| {
        type_at_end(e, "y");
        e.request_close(win, cx);
        e.journal.as_ref().unwrap().settled().path().to_path_buf()
    });
    assert!(journal.exists());
    cx.simulate_prompt_answer("Don't Save");
    cx.run_until_parked();
    // Removed in the background, and before the file is opened again.
    super::journal_at(&super::canonical_path(&d.path));
    assert!(!journal.exists());
    assert_eq!(fs::read(&d.path).unwrap(), b"x");
    assert_eq!(*log.borrow(), [CloseEvent::Closed]);
}

#[gpui_kit::test]
fn saving_an_untitled_document_asks_for_a_path(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("new.md");
    let w = cx.add_window(|_, cx| Editor::open(None, cx.focus_handle()));
    w.update(cx, |e, win, cx| {
        e.insert("hello", true);
        e.save_or_ask(win, cx);
    })
    .unwrap();
    let t = target.clone();
    cx.simulate_new_path_selection(move |_| Some(t));
    cx.run_until_parked();
    assert_eq!(fs::read(&target).unwrap(), b"hello");
    w.update(cx, |e, _, _| {
        assert_eq!(e.path.as_deref(), Some(target.as_path()));
        assert!(!e.buffer.is_dirty());
        assert!(e.disk.is_some());
    })
    .unwrap();
}

// Regression tests from the Neon review.

#[gpui_kit::test]
fn failed_save_as_keeps_the_path_and_the_journal(cx: &mut TestAppContext) {
    let d = open(cx, b"x");
    with(cx, &d, |e, _, _| {
        type_at_end(e, "y");
        let journal = e.journal.as_ref().unwrap().settled().path().to_path_buf();
        assert!(journal.exists());
        let bad = d.path.parent().unwrap().join("no-such-dir").join("b.md");
        assert!(!e.write_to(&bad));
        assert_eq!(e.path.as_deref(), Some(d.path.as_path()));
        assert!(journal.exists(), "unsaved work is still recoverable");
        assert!(e.buffer.is_dirty());
        assert!(!e.check_disk(), "still compared with the right file");
    });
}

/// The journal can't be written: the user is told once, and no longer
/// once it can.
#[gpui_kit::test]
fn work_that_cannot_be_journaled_is_told(cx: &mut TestAppContext) {
    let d = open(cx, b"x");
    let dir = tempfile::tempdir().unwrap();
    // A file where the journal's directory should be.
    let at = dir.path().join("journal");
    fs::write(&at, "").unwrap();
    with(cx, &d, |e, _, cx| {
        let journal = markaround_text::journal::Journal::new(&at, &d.path);
        e.journal = Some(super::JournalWriter::new(journal));
        let settled = |e: &mut Editor| {
            e.journal.as_ref().unwrap().settled();
            e.follow_journal()
        };
        type_at_end(e, "y");
        assert!(settled(e));
        let said = e.status.text().unwrap().to_string();
        assert!(said.contains("not protected from a crash"), "{said}");
        e.status.clear();
        type_at_end(e, "z");
        assert!(!settled(e) && e.status.get().is_none(), "dismissed");
        // Saved, and the new work can't be kept either: told again.
        e.save(cx);
        let journal = markaround_text::journal::Journal::new(&at, &d.path);
        e.journal = Some(super::JournalWriter::new(journal));
        type_at_end(e, "a");
        assert!(settled(e));
        assert_eq!(e.status.text(), Some(said.as_str()));
        fs::remove_file(&at).unwrap();
        type_at_end(e, "!");
        assert!(settled(e) && e.status.get().is_none());
    });
}

/// Undoing back to the saved text, and Save, leave no journal.
#[gpui_kit::test]
fn a_clean_document_has_no_journal(cx: &mut TestAppContext) {
    let d = open(cx, b"x");
    with(cx, &d, |e, _, cx| {
        let exists = |e: &Editor| e.journal.as_ref().unwrap().settled().path().exists();
        type_at_end(e, "y");
        assert!(exists(e));
        e.undo();
        assert!(!exists(e));
        type_at_end(e, "z");
        e.save(cx);
        assert!(!exists(e));
    });
}

/// E2E bug: unsaved text in a file not created yet was journaled but
/// not recovered after a crash, because only a file that exists read
/// its journal. Opened through a linked folder, so the key must be the
/// canonical one `adopt_path` uses after the first save.
#[cfg(unix)]
#[gpui_kit::test]
fn a_new_files_unsaved_text_is_recovered(cx: &mut TestAppContext) {
    // The recovery notice draws a themed button.
    crate::ribbon::init_for_tests(cx);
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    fs::create_dir(&real).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let path = link.join("new.md");
    let p = path.clone();
    let w = cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()));
    let journal = w
        .update(cx, |e, _, _| {
            e.insert("UNSAVED", true);
            e.sync_journal();
            e.journal.as_ref().unwrap().settled().path().to_path_buf()
        })
        .unwrap();
    let expected = markaround_text::journal::Journal::new(
        &crate::journal_dir(),
        &super::canonical_path(&real.join("new.md")),
    );
    assert_eq!(journal, expected.path());
    // A crash: the window never closes. The next launch opens the file.
    let p = path.clone();
    let w = cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()));
    w.update(cx, |e, _, cx| {
        assert_eq!(e.buffer.text(), "UNSAVED");
        assert!(e.buffer.is_dirty());
        assert_eq!(e.status.text(), Some("Recovered unsaved changes."));
        e.save(cx);
        assert_eq!(fs::read(&path).unwrap(), b"UNSAVED");
        assert_eq!(e.journal.as_ref().unwrap().settled().path(), journal);
        assert!(!journal.exists());
    })
    .unwrap();
}

/// Open the Document again, as the launch after a crash would: its window
/// never closed.
fn open_after_crash(cx: &mut TestAppContext, d: &Doc) -> WindowHandle<Editor> {
    // The recovery Notice draws a themed button.
    crate::ribbon::init_for_tests(cx);
    with(cx, d, |e, _, _| {
        e.sync_journal();
        e.journal.as_ref().unwrap().settled();
    });
    let p = d.path.clone();
    cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()))
}

/// Issue #132: unsaved work on a file that changed after the crash was put
/// in a `.stale` file only a Notice named. It comes back beside the banner,
/// is never saved over the file unasked, and Reload can be undone.
#[gpui_kit::test]
fn work_on_a_file_changed_since_the_crash_comes_back(cx: &mut TestAppContext) {
    // Bytes a save must keep: a BOM and mixed line endings.
    let d = open(cx, b"\xEF\xBB\xBFone\r\ntwo\n");
    let mine = b"\xEF\xBB\xBFone\r\ntwo\nMINE";
    with(cx, &d, |e, _, _| type_at_end(e, "MINE"));
    fs::write(&d.path, b"theirs\n").unwrap();
    let w = open_after_crash(cx, &d);
    w.update(cx, |e, _, cx| {
        assert_eq!(e.buffer.save_bytes(), mine);
        assert!(e.buffer.is_dirty());
        assert_eq!(e.status.text(), Some("Recovered unsaved changes."));
        assert!(matches!(e.external, Some(External::Changed(_))));
        assert!(!e.check_disk(), "the banner is up already");
        assert!(e.try_save(cx).is_err());
        assert_eq!(fs::read(&d.path).unwrap(), b"theirs\n");
        let journal = e.journal.as_ref().unwrap().settled().path().to_path_buf();
        assert!(journal.exists(), "another crash loses nothing either");
        e.reload();
        assert_eq!(e.buffer.text(), "theirs\n");
        assert!(!e.buffer.is_dirty() && e.external.is_none());
        e.undo();
        assert_eq!(e.buffer.save_bytes(), mine);
        assert!(e.buffer.is_dirty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn keep_mine_after_a_crash_saves_the_recovered_bytes(cx: &mut TestAppContext) {
    let d = open(cx, b"\xEF\xBB\xBFone\r\ntwo\n");
    with(cx, &d, |e, _, _| type_at_end(e, "MINE"));
    fs::write(&d.path, b"theirs\n").unwrap();
    let w = open_after_crash(cx, &d);
    w.update(cx, |e, _, cx| {
        e.keep_mine();
        assert!(e.try_save(cx).is_ok());
        assert_eq!(fs::read(&d.path).unwrap(), b"\xEF\xBB\xBFone\r\ntwo\nMINE");
        assert!(!e.buffer.is_dirty());
        assert!(!e.journal.as_ref().unwrap().settled().path().exists());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_file_changed_back_takes_the_recovery_banner_down(cx: &mut TestAppContext) {
    let d = open(cx, b"base");
    with(cx, &d, |e, _, _| type_at_end(e, " mine"));
    fs::write(&d.path, b"theirs").unwrap();
    let w = open_after_crash(cx, &d);
    w.update(cx, |e, _, _| {
        assert!(e.external.is_some());
        fs::write(&d.path, b"base").unwrap();
        e.disk = None; // as if the mtime moved
        assert!(e.check_disk());
        assert_eq!(e.external, None);
        assert_eq!(e.buffer.text(), "base mine");
        assert!(e.buffer.is_dirty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn work_on_a_file_deleted_since_the_crash_comes_back(cx: &mut TestAppContext) {
    let d = open(cx, b"base");
    with(cx, &d, |e, _, _| type_at_end(e, " mine"));
    fs::remove_file(&d.path).unwrap();
    let w = open_after_crash(cx, &d);
    w.update(cx, |e, _, cx| {
        assert_eq!(e.buffer.text(), "base mine");
        assert_eq!(e.external, Some(External::Deleted));
        assert!(!e.check_disk(), "reported once");
        assert!(e.try_save(cx).is_ok());
        assert_eq!(fs::read(&d.path).unwrap(), b"base mine");
    })
    .unwrap();
}

/// Work on a file that is no longer text, or can't be written, was left in
/// the journal without a word, and a later reload removed it.
#[gpui_kit::test]
fn work_on_a_file_now_read_only_comes_back_editable(cx: &mut TestAppContext) {
    let d = open(cx, b"base");
    with(cx, &d, |e, _, _| type_at_end(e, " mine"));
    fs::write(&d.path, b"\xFFbad").unwrap();
    let w = open_after_crash(cx, &d);
    w.update(cx, |e, _, cx| {
        assert_eq!(e.read_only, None);
        assert_eq!(e.buffer.text(), "base mine");
        assert!(matches!(e.external, Some(External::Changed(_))));
        e.reload();
        assert_eq!(e.buffer.text(), "base mine", "refused: it has no undo");
        assert!(e.try_save(cx).is_err());
    })
    .unwrap();

    let d = open(cx, b"base");
    with(cx, &d, |e, _, _| type_at_end(e, " mine"));
    let was = fs::metadata(&d.path).unwrap().permissions();
    let mut locked = was.clone();
    locked.set_readonly(true);
    fs::set_permissions(&d.path, locked).unwrap();
    let w = open_after_crash(cx, &d);
    w.update(cx, |e, _, cx| {
        assert_eq!(e.buffer.text(), "base mine");
        assert_eq!((&e.read_only, e.external), (&None, None));
        assert!(e.try_save(cx).is_err());
        assert_eq!(fs::read(&d.path).unwrap(), b"base");
    })
    .unwrap();
    // Windows can't remove a read-only file.
    fs::set_permissions(&d.path, was).unwrap();
}

#[cfg(unix)]
#[gpui_kit::test]
fn work_on_a_file_that_cannot_be_read_comes_back(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let d = open(cx, b"base");
    with(cx, &d, |e, _, _| type_at_end(e, " mine"));
    fs::write(&d.path, b"theirs").unwrap();
    fs::set_permissions(&d.path, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&d.path).is_ok() {
        return; // root reads anything
    }
    let w = open_after_crash(cx, &d);
    w.update(cx, |e, _, cx| {
        assert_eq!(e.buffer.text(), "base mine");
        assert_eq!((&e.read_only, e.external), (&None, None));
        assert!(e.try_save(cx).is_err());
        fs::set_permissions(&d.path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(e.check_disk());
        assert!(matches!(e.external, Some(External::Changed(_))));
        assert_eq!(e.buffer.text(), "base mine");
    })
    .unwrap();
}

/// A crash between a save and the removal of its journal leaves one that
/// matches the file. It must not come back as unsaved work once the file
/// has changed.
#[gpui_kit::test]
fn a_journal_that_matches_its_file_is_removed(cx: &mut TestAppContext) {
    let d = open(cx, b"base");
    with(cx, &d, |e, _, _| type_at_end(e, " mine"));
    fs::write(&d.path, b"base mine").unwrap();
    let w = open_after_crash(cx, &d);
    w.update(cx, |e, _, _| {
        assert!(!e.buffer.is_dirty());
        assert_eq!((e.external, e.status.text()), (None, None));
        assert!(!e.journal.as_ref().unwrap().settled().path().exists());
    })
    .unwrap();
}

/// Neon: an empty journal for a file not created yet was left there, and
/// emptied the file another program created later. Text the user took out
/// of a file since deleted is still their work.
#[gpui_kit::test]
fn an_empty_journal_goes_with_a_new_file_only(cx: &mut TestAppContext) {
    use markaround_text::journal::{content_hash, Journal};
    crate::ribbon::init_for_tests(cx);
    let dir = tempfile::tempdir().unwrap();
    for (base, kept) in [(&b""[..], false), (&b"base"[..], true)] {
        let path = dir.path().join(format!("{}.md", base.len()));
        let journal = Journal::new(&crate::journal_dir(), &super::canonical_path(&path));
        let empty = markaround_text::Buffer::new().snapshot();
        journal.write(content_hash(base), &empty).unwrap();
        let w = cx.add_window(move |_, cx| Editor::open(Some(path), cx.focus_handle()));
        w.update(cx, |e, _, _| {
            assert_eq!(e.external, kept.then_some(External::Deleted));
            assert_eq!(e.buffer.is_dirty(), kept);
        })
        .unwrap();
        assert_eq!(journal.path().exists(), kept);
    }
}

/// Neon review: unsaved work holding a NUL (typed, pasted, an Agent
/// Edit) was journaled, but after a crash it didn't open as text and
/// was dropped without a word. It is kept aside, and the notice says
/// where.
#[gpui_kit::test]
fn unsaved_work_with_a_nul_is_kept_aside_after_a_crash(cx: &mut TestAppContext) {
    crate::ribbon::init_for_tests(cx);
    let d = open(cx, b"a");
    let journal = with(cx, &d, |e, _, _| {
        type_at_end(e, "\0b");
        e.sync_journal();
        e.journal.as_ref().unwrap().settled().path().to_path_buf()
    });
    let stale = journal.with_extension("stale");
    // A crash: the window never closes. The next launch opens the file.
    let p = d.path.clone();
    let w = cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()));
    w.update(cx, |e, _, _| {
        assert_eq!(e.buffer.text(), "a");
        assert!(!e.buffer.is_dirty());
        assert_eq!(
            e.status.text().map(str::to_owned),
            Some(format!(
                "Unsaved work holds a NUL character and can't come back as text; kept in {}",
                stale.display()
            ))
        );
    })
    .unwrap();
    assert!(!journal.exists());
    assert!(fs::read(&stale).unwrap().windows(3).any(|w| w == b"a\0b"));
    let _ = fs::remove_file(&stale);
}

/// E2E bug: saving through a symbolic link replaced the link with a
/// regular file and left its target as it was. Also a link to a link,
/// and one to a file not created yet.
#[cfg(unix)]
#[gpui_kit::test]
fn saving_through_a_link_writes_its_target(cx: &mut TestAppContext) {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::create_dir(d.join("sub")).unwrap();
    fs::write(d.join("sub/real.md"), b"Real target\n").unwrap();
    symlink("sub/real.md", d.join("link.md")).unwrap();
    symlink("link.md", d.join("chain.md")).unwrap();
    symlink("sub/later.md", d.join("dangling.md")).unwrap();
    for (name, target, want) in [
        ("link.md", "sub/real.md", &b"Real target\n_A"[..]),
        ("chain.md", "sub/real.md", b"Real target\n_A_B"),
        ("dangling.md", "sub/later.md", b"_C"),
    ] {
        let p = d.join(name);
        let w = cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()));
        w.update(cx, |e, window, cx| {
            e.watch(window, cx);
            let tail = &want[want.len() - 2..];
            type_at_end(e, std::str::from_utf8(tail).unwrap());
            assert!(e.try_save(cx).is_ok());
            assert_eq!(e.path.as_deref(), Some(d.join(name).as_path()));
        })
        .unwrap();
        // Closed, so the next link to the same file may open it.
        w.update(cx, |_, window, _| window.remove_window()).unwrap();
        cx.run_until_parked();
        assert!(fs::symlink_metadata(d.join(name))
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(d.join(target)).unwrap(), want, "{name}");
    }
    let mut names: Vec<_> = fs::read_dir(d.join("sub"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, ["later.md", "real.md"], "no temp file left");
}

fn set_ro(p: &Path, ro: bool) {
    let mut perm = fs::metadata(p).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)] // undoes our own
    perm.set_readonly(ro);
    fs::set_permissions(p, perm).unwrap();
}

/// Neon review: a change on disk that left valid text but made the
/// file read-only reloaded it writable. It goes read-only in Source
/// Mode in every view, also when the user Reloads over unsaved changes.
#[gpui_kit::test]
fn a_reload_that_makes_the_file_read_only_locks_it(cx: &mut TestAppContext) {
    use crate::live::ViewMode;
    let ro = Some("File is read-only: opened read-only.");
    let d = open(cx, b"a\n");
    with(cx, &d, |e, window, cx| {
        let other = e.add_view(window, cx);
        fs::write(&d.path, b"b\n").unwrap();
        set_ro(&d.path, true);
        assert!(e.check_disk());
        assert_eq!(e.buffer.text(), "b\n");
        assert_eq!(e.read_only.as_deref(), ro);
        assert_eq!(e.view.mode, ViewMode::Source);
        assert_eq!(e.with_view(other, |e| e.view.mode), Some(ViewMode::Source));
    });
    set_ro(&d.path, false);
    // Unsaved changes: the banner, then Reload takes the file's text.
    let d = open(cx, b"a\n");
    with(cx, &d, |e, _, _| {
        type_at_end(e, "mine");
        fs::write(&d.path, b"theirs\n").unwrap();
        set_ro(&d.path, true);
        assert!(e.check_disk());
        assert!(e.external.is_some());
        assert_eq!(e.read_only, None);
        e.reload();
        assert_eq!(e.buffer.text(), "theirs\n");
        assert!(!e.buffer.is_dirty());
        assert_eq!(e.read_only.as_deref(), ro);
        assert_eq!(e.view.mode, ViewMode::Source);
    });
    set_ro(&d.path, false);
}

/// Neon review: a chmod or attrib alone changes neither the modified
/// time nor the length, so it went unnoticed. A clean Document locks
/// when its file goes read-only and unlocks, back in Live Preview,
/// when it can be written again; one with unsaved changes stays
/// editable, and its save is refused.
#[gpui_kit::test]
fn a_permission_change_alone_is_followed(cx: &mut TestAppContext) {
    use crate::live::ViewMode;
    let d = open(cx, b"a\n");
    with(cx, &d, |e, window, cx| {
        let other = e.add_view(window, cx);
        set_ro(&d.path, true);
        assert!(e.check_disk());
        assert_eq!(e.read_only.as_deref(), Some(crate::FILE_READ_ONLY));
        assert_eq!(e.view.mode, ViewMode::Source);
        assert_eq!(e.with_view(other, |e| e.view.mode), Some(ViewMode::Source));
        assert!(!e.check_disk(), "seen once");
        set_ro(&d.path, false);
        assert!(e.check_disk());
        assert_eq!(e.read_only, None);
        assert_eq!(e.view.mode, ViewMode::Live);
        assert_eq!(e.with_view(other, |e| e.view.mode), Some(ViewMode::Live));
        // Unsaved changes: editable, but not saved over a read-only file.
        type_at_end(e, "b");
        set_ro(&d.path, true);
        e.check_disk();
        assert_eq!(e.read_only, None);
        assert!(e.try_save(cx).is_err());
        e.undo(); // else it would be recovered below
    });
    set_ro(&d.path, false);
    assert_eq!(fs::read(&d.path).unwrap(), b"a\n");
    // Locked when opened, and changed while it is writable again.
    set_ro(&d.path, true);
    let p = d.path.clone();
    let w = cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()));
    set_ro(&d.path, false);
    fs::write(&d.path, b"new\n").unwrap();
    w.update(cx, |e, _, _| {
        assert!(e.check_disk());
        assert_eq!(e.buffer.text(), "new\n");
        assert_eq!(e.read_only, None);
        assert_eq!(e.view.mode, ViewMode::Live);
    })
    .unwrap();
}

/// E2E bug: a read-only file opened writable, and Save replaced it
/// (the rename ignores its permissions). It opens read-only now; and
/// one made read-only after opening is not saved.
#[gpui_kit::test]
fn a_read_only_file_is_never_replaced(cx: &mut TestAppContext) {
    use crate::live::ViewMode;
    let d = open(cx, b"x");
    set_ro(&d.path, true);
    let p = d.path.clone();
    let w = cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()));
    w.update(cx, |e, _, cx| {
        assert_eq!(
            e.read_only.as_deref(),
            Some("File is read-only: opened read-only.")
        );
        assert_eq!(e.view.mode, ViewMode::Source);
        assert!(e.try_save(cx).is_err());
    })
    .unwrap();
    // Writable when opened, read-only by the time of saving.
    set_ro(&d.path, false);
    with(cx, &d, |e, _, cx| {
        assert_eq!(e.read_only, None);
        type_at_end(e, "y");
        set_ro(&d.path, true);
        assert!(e.try_save(cx).is_err());
        assert_eq!(e.status.text(), Some("Not saved: the file is read-only."));
        assert!(e.buffer.is_dirty());
    });
    assert_eq!(fs::read(&d.path).unwrap(), b"x");
    set_ro(&d.path, false);
}

/// Neon review: a file whose permissions don't let this user write it
/// (another user's 0644 file; here the owner's write bit is off but
/// others' are on) passed `readonly()`, so it opened writable and Save
/// replaced it. It opens read-only now, and a save is refused.
#[cfg(unix)]
#[gpui_kit::test]
fn a_file_this_user_cant_write_is_never_replaced(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &Path, m: u32| fs::set_permissions(p, fs::Permissions::from_mode(m)).unwrap();
    let d = open(cx, b"x");
    mode(&d.path, 0o422);
    assert!(!fs::metadata(&d.path).unwrap().permissions().readonly());
    if fs::OpenOptions::new().write(true).open(&d.path).is_ok() {
        return; // root writes anything
    }
    let before = fs::metadata(&d.path).unwrap().modified().unwrap();
    let p = d.path.clone();
    let w = cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()));
    w.update(cx, |e, _, cx| {
        assert_eq!(
            e.read_only.as_deref(),
            Some("File is read-only: opened read-only.")
        );
        assert!(e.try_save(cx).is_err());
    })
    .unwrap();
    mode(&d.path, 0o644);
    with(cx, &d, |e, _, cx| {
        type_at_end(e, "y");
        mode(&d.path, 0o422);
        assert!(e.try_save(cx).is_err());
        assert_eq!(e.status.text(), Some("Not saved: the file is read-only."));
    });
    mode(&d.path, 0o644);
    assert_eq!(fs::read(&d.path).unwrap(), b"x");
    // Looking changed nothing.
    assert_eq!(fs::metadata(&d.path).unwrap().modified().unwrap(), before);
}

/// E2E bug: UTF-16 without a BOM opened writable (it is valid UTF-8
/// full of NULs) and Save corrupted it. It opens read-only in Source
/// Mode, as UTF-16 with a BOM does (PRD 4.1).
#[gpui_kit::test]
fn utf16_without_a_bom_opens_read_only(cx: &mut TestAppContext) {
    use crate::live::ViewMode;
    let bytes = b"H\x00i\x00\n\x00";
    let d = open(cx, bytes);
    with(cx, &d, |e, _, cx| {
        assert_eq!(
            e.read_only.as_deref(),
            Some("Not UTF-8 text: opened read-only.")
        );
        assert_eq!(e.view.mode, ViewMode::Source);
        assert_eq!(e.buffer.text(), "H\u{2400}i\u{2400}\n\u{2400}");
        e.insert("X", true);
        assert!(e.try_save(cx).is_err());
    });
    assert_eq!(fs::read(&d.path).unwrap(), bytes);
}

/// Neon review: a link to a file not created yet was keyed by the link
/// (`canonicalize` fails on it) and journaled by its target after the
/// first save, so the open-files list and the journal disagreed: the
/// file could open twice. Both key the target now, before and after
/// the save; a save moves the key when the link was retargeted; and a
/// closed Editor leaves no key behind, whatever its path resolves to.
#[cfg(unix)]
#[gpui_kit::test]
fn a_link_to_a_file_not_created_yet_is_keyed_by_its_target(cx: &mut TestAppContext) {
    use super::{canonical_path, editor_for, open_key};
    use std::os::unix::fs::symlink;
    cx.update(gpui_kit::init);
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path().canonicalize().unwrap();
    fs::create_dir(d.join("sub")).unwrap();
    symlink("sub/later.md", d.join("dangling.md")).unwrap();
    let (link, target) = (d.join("dangling.md"), d.join("sub/later.md"));
    assert_eq!(canonical_path(&link), target);
    let p = link.clone();
    let w = cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()));
    let id = w
        .update(cx, |e, window, cx| {
            e.watch(window, cx);
            assert_eq!(
                e.journal.as_ref().unwrap().settled().path(),
                journal_of(&target)
            );
            cx.entity_id()
        })
        .unwrap();
    let held = |cx: &mut TestAppContext, p: &Path| cx.update(|cx| editor_for(p, cx));
    assert_eq!(held(cx, &target), Some(id));
    // Save As onto the link from another tab is refused.
    let other = cx.add_window(|_, cx| Editor::open(None, cx.focus_handle()));
    let l = link.clone();
    other
        .update(cx, |e, _, cx| {
            e.insert("other", true);
            assert!(!e.save_as_to(l, cx));
        })
        .unwrap();
    w.update(cx, |e, _, cx| {
        e.insert("A", true);
        assert!(e.try_save(cx).is_ok());
        assert_eq!(
            e.journal.as_ref().unwrap().settled().path(),
            journal_of(&target)
        );
    })
    .unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"A");
    assert_eq!(held(cx, &link), Some(id));
    assert_eq!(held(cx, &target), Some(id));
    // Retargeted since: the save writes the new target, keyed so.
    fs::remove_file(&link).unwrap();
    symlink("sub/moved.md", &link).unwrap();
    let moved = d.join("sub/moved.md");
    w.update(cx, |e, _, cx| {
        e.insert("B", true);
        assert!(e.try_save(cx).is_ok());
    })
    .unwrap();
    assert_eq!(fs::read(&moved).unwrap(), b"AB");
    assert_eq!(cx.update(|cx| open_key(id, cx)), Some(moved.clone()));
    assert_eq!(held(cx, &target), None);
    // Retargeted again, then closed: its key still goes.
    fs::remove_file(&link).unwrap();
    symlink("sub/later.md", &link).unwrap();
    w.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
    assert_eq!(held(cx, &moved), None);
    assert_eq!(cx.update(|cx| open_key(id, cx)), None);
}

/// Neon review: a loop of links made saving write the path as named,
/// replacing the link with a regular file. The save fails instead.
#[cfg(unix)]
#[gpui_kit::test]
fn saving_through_a_loop_of_links_fails_and_keeps_them(cx: &mut TestAppContext) {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a.md"), dir.path().join("b.md"));
    symlink("b.md", &a).unwrap();
    symlink("a.md", &b).unwrap();
    let p = a.clone();
    let w = cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()));
    let other = cx.add_window(|_, cx| Editor::open(None, cx.focus_handle()));
    w.update(cx, |e, _, cx| {
        e.read_only = None; // as if it opened: a loop can't be read
        e.insert("x", true);
        // Refused before writing: the file can't be read to check it.
        assert!(e.try_save(cx).is_err());
        assert!(e.buffer.is_dirty());
    })
    .unwrap();
    let p = b.clone();
    other
        .update(cx, |e, _, cx| {
            e.insert("y", true);
            assert!(!e.save_as_to(p, cx));
            assert!(e.status.text().unwrap().starts_with("Save failed: "));
        })
        .unwrap();
    for p in [&a, &b] {
        assert!(fs::symlink_metadata(p).unwrap().file_type().is_symlink());
    }
}

#[cfg(unix)]
fn journal_of(p: &Path) -> PathBuf {
    markaround_text::journal::Journal::new(&crate::journal_dir(), p)
        .path()
        .to_path_buf()
}

/// Neon review: a link's relative target joined onto a `\\?\` folder
/// kept its `..`, which Windows doesn't fold there, so the save failed.
#[test]
fn a_link_target_is_joined_with_dots_folded() {
    use super::join_folded;
    let root = if cfg!(windows) { r"C:\repo" } else { "/repo" };
    let dir = Path::new(root).join("sub");
    let want = Path::new(root).join("real.md");
    assert_eq!(join_folded(&dir, Path::new("../real.md")), want);
    assert_eq!(join_folded(&dir, Path::new("./../x/../real.md")), want);
    assert_eq!(join_folded(&dir, Path::new("real.md")), dir.join("real.md"));
    // An absolute target replaces the folder.
    assert_eq!(join_folded(&dir, &want), want);
    #[cfg(windows)]
    assert_eq!(
        join_folded(Path::new(r"\\?\C:\repo\sub"), Path::new(r"..\real.md")),
        Path::new(r"\\?\C:\repo\real.md")
    );
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_new_file_is_journaled_under_its_canonical_path(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    fs::create_dir(&real).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let path = link.join("new.md");
    let p = path.clone();
    let w = cx.add_window(move |_, cx| Editor::open(Some(p), cx.focus_handle()));
    w.update(cx, |e, _, cx| {
        e.insert("a", true);
        e.save(cx);
        e.insert("b", true);
        let expected = markaround_text::journal::Journal::new(
            &crate::journal_dir(),
            &fs::canonicalize(&path).unwrap(),
        );
        // Reopening looks the journal up by the canonical path.
        assert_eq!(
            e.journal.as_ref().unwrap().settled().path(),
            expected.path()
        );
        assert!(expected.path().exists());
    })
    .unwrap();
}

#[cfg(unix)]
#[gpui_kit::test]
fn save_refuses_a_file_it_cannot_read(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let d = open(cx, b"x");
    fs::set_permissions(&d.path, fs::Permissions::from_mode(0o200)).unwrap();
    if fs::read(&d.path).is_ok() {
        return; // running as root: nothing is unreadable
    }
    with(cx, &d, |e, _, cx| {
        type_at_end(e, "y");
        e.save(cx);
        assert!(e.buffer.is_dirty());
        assert!(e.status.text().unwrap().starts_with("Not saved"));
    });
    fs::set_permissions(&d.path, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read(&d.path).unwrap(), b"x");
}

#[gpui_kit::test]
fn reload_to_non_utf8_keeps_unsaved_work(cx: &mut TestAppContext) {
    let d = open(cx, b"base\n");
    with(cx, &d, |e, _, _| {
        type_at_end(e, "mine");
        fs::write(&d.path, b"\xFF\xFEu\x00t\x00f\x00").unwrap();
        e.check_disk();
        e.reload();
        assert_eq!(e.buffer.text(), "base\nmine");
        assert!(e.buffer.is_dirty());
        assert_eq!(e.read_only, None);
        assert!(e.journal.as_ref().unwrap().settled().path().exists());
        assert!(e.status.get().is_some());
        e.undo();
        assert_eq!(e.buffer.text(), "base\n", "undo history kept");
    });
}

#[gpui_kit::test]
fn deleting_a_read_only_file_does_not_trap_the_window(cx: &mut TestAppContext) {
    let d = open(cx, b"\xFFbad");
    let log = close_log(cx, d.w);
    with(cx, &d, |e, win, cx| {
        fs::remove_file(&d.path).unwrap();
        assert!(e.check_disk());
        assert_eq!(e.external, Some(External::Deleted));
        assert!(!e.buffer.is_dirty());
        e.keep_mine();
        assert!(!e.buffer.is_dirty());
        e.request_close(win, cx)
    });
    cx.run_until_parked();
    assert_eq!(*log.borrow(), [CloseEvent::Closed]);
}

#[gpui_kit::test]
fn a_file_briefly_deleted_and_restored_leaves_the_document_clean(cx: &mut TestAppContext) {
    let d = open(cx, b"same\n");
    with(cx, &d, |e, _, _| {
        fs::remove_file(&d.path).unwrap();
        e.check_disk();
        assert!(e.buffer.is_dirty());
        fs::write(&d.path, b"same\n").unwrap();
        e.check_disk();
        assert_eq!(e.external, None);
        assert!(!e.buffer.is_dirty());
        assert!(!e.journal.as_ref().unwrap().settled().path().exists());
        // And it follows the file silently again.
        fs::write(&d.path, b"theirs, longer\n").unwrap();
        e.check_disk();
        assert_eq!(e.buffer.text(), "theirs, longer\n");
    });
}

#[gpui_kit::test]
fn closing_stays_guarded_while_save_as_is_up(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("new.md");
    let w = cx.add_window(|_, cx| Editor::open(None, cx.focus_handle()));
    let log = close_log(cx, w);
    w.update(cx, |e, win, cx| {
        e.insert("hello", true);
        e.request_close(win, cx);
    })
    .unwrap();
    cx.simulate_prompt_answer("Save");
    cx.run_until_parked();
    // The Save As dialog is up: closing again doesn't prompt, and a
    // second Save As doesn't stack a dialog.
    w.update(cx, |e, win, cx| {
        e.save_as(false, win, cx);
        e.request_close(win, cx)
    })
    .unwrap();
    assert!(!cx.has_pending_prompt());
    assert!(log.borrow().is_empty());
    let t = target.clone();
    cx.simulate_new_path_selection(move |_| Some(t));
    cx.run_until_parked();
    assert_eq!(fs::read(&target).unwrap(), b"hello");
    assert_eq!(*log.borrow(), [CloseEvent::Closed]);
}

#[gpui_kit::test]
fn cancelling_save_as_on_close_keeps_the_document(cx: &mut TestAppContext) {
    let w = cx.add_window(|_, cx| Editor::open(None, cx.focus_handle()));
    let log = close_log(cx, w);
    w.update(cx, |e, win, cx| {
        e.insert("hello", true);
        e.request_close(win, cx);
    })
    .unwrap();
    cx.simulate_prompt_answer("Save");
    cx.run_until_parked();
    cx.simulate_new_path_selection(|_| None);
    cx.run_until_parked();
    assert_eq!(*log.borrow(), [CloseEvent::Kept]);
    w.update(cx, |e, _, _| assert!(!e.closing)).unwrap();
}

#[gpui_kit::test]
fn resolving_the_banner_clears_the_save_refusal(cx: &mut TestAppContext) {
    let d = open(cx, b"base\n");
    with(cx, &d, |e, _, cx| {
        type_at_end(e, "mine");
        fs::write(&d.path, b"theirs\n").unwrap();
        e.save(cx);
        assert!(e.status.get().is_some());
        e.keep_mine();
        assert!(e.status.get().is_none());
        fs::write(&d.path, b"other!\n").unwrap();
        e.save(cx);
        assert!(e.status.get().is_some());
        e.reload();
        assert!(e.status.get().is_none());
    });
}

#[gpui_kit::test]
fn probe_reads_only_when_the_stamp_moves(cx: &mut TestAppContext) {
    let d = open(cx, b"abc");
    let last = with(cx, &d, |e, _, _| e.disk);
    assert!(matches!(
        super::disk::probe(&d.path, last),
        super::disk::Probe::Same
    ));
    fs::write(&d.path, b"abcd").unwrap();
    assert!(matches!(
        super::disk::probe(&d.path, last),
        super::disk::Probe::Read { .. }
    ));
    fs::remove_file(&d.path).unwrap();
    assert!(matches!(
        super::disk::probe(&d.path, last),
        super::disk::Probe::Missing
    ));
}

#[gpui_kit::test]
fn closing_while_save_as_is_up_never_wedges(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("new.md");
    let w = cx.add_window(|_, cx| Editor::open(None, cx.focus_handle()));
    let log = close_log(cx, w);
    w.update(cx, |e, win, cx| {
        e.insert("hello", true);
        e.save_or_ask(win, cx); // Save As dialog up, not closing
        e.request_close(win, cx);
        // A Save As for a close, refused because one is up, says so too.
        e.save_as(true, win, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt(), "no prompt over the dialog");
    assert_eq!(*log.borrow(), [CloseEvent::Kept, CloseEvent::Kept]);
    w.update(cx, |e, _, _| assert!(!e.closing)).unwrap();
    let t = target.clone();
    cx.simulate_new_path_selection(move |_| Some(t));
    cx.run_until_parked();
    // Saved, so the next close goes straight through.
    w.update(cx, |e, win, cx| e.request_close(win, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(log.borrow().last(), Some(&CloseEvent::Closed));
}

#[test]
fn canonical_path_resolves_a_file_not_created_yet() {
    let dir = tempfile::tempdir().unwrap();
    let a = super::canonical_path(&dir.path().join("x.md"));
    let b = super::canonical_path(&dir.path().join(".").join("x.md"));
    assert_eq!(a, b);
    fs::write(dir.path().join("x.md"), b"").unwrap();
    assert_eq!(super::canonical_path(&dir.path().join("x.md")), a);
}
