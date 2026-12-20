//! Tests of a window's tabs and windows.

use super::{all, in_some_window, reopen, tell_cannot_open, Workspace};
use gpui_kit::{TestAppContext, WindowHandle};
use std::fs;
use std::path::PathBuf;

pub(super) fn files(names: &[(&str, &str)]) -> (tempfile::TempDir, Vec<PathBuf>) {
    let dir = tempfile::tempdir().unwrap();
    let paths = names
        .iter()
        .map(|(n, text)| {
            let p = dir.path().join(n);
            fs::write(&p, text).unwrap();
            p
        })
        .collect();
    (dir, paths)
}

pub(super) fn workspace(cx: &mut TestAppContext, paths: Vec<PathBuf>) -> WindowHandle<Workspace> {
    crate::ribbon::init_for_tests(cx);
    cx.add_window(move |window, cx| Workspace::new(None, paths, window, cx))
}

fn names(cx: &mut TestAppContext, w: WindowHandle<Workspace>) -> Vec<String> {
    w.update(cx, |ws, _, cx| {
        ws.editors().map(|e| e.read(cx).file_name()).collect()
    })
    .unwrap()
}

pub(super) fn type_in(cx: &mut TestAppContext, w: WindowHandle<Workspace>, i: usize, s: &str) {
    w.update(cx, |ws, _, cx| {
        let e = ws.editors().nth(i).unwrap().clone();
        e.update(cx, |e, cx| {
            e.insert(s, true);
            cx.notify(); // as every input path does
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn quick_reopens_open_one_window(cx: &mut TestAppContext) {
    crate::ribbon::init_for_tests(cx);
    cx.update(|cx| {
        reopen(cx);
        reopen(cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| all(cx).len()), 1);
}

#[gpui_kit::test]
fn app_commands_with_no_window_share_the_one_they_open(cx: &mut TestAppContext) {
    crate::ribbon::init_for_tests(cx);
    let shown = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    cx.update(|cx| {
        for _ in 0..2 {
            let shown = shown.clone();
            in_some_window(cx, move |h, _| shown.borrow_mut().push(h));
        }
    });
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| all(cx).len()), 1);
    let shown = shown.borrow();
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0], shown[1]);
}

#[gpui_kit::test]
fn a_failed_open_is_told_in_the_window_or_on_stderr(cx: &mut TestAppContext) {
    let w = workspace(cx, vec![]);
    let ws = w.update(cx, |_, _, cx| cx.entity().downgrade()).unwrap();
    let mut async_cx = cx.to_async();
    assert!(tell_cannot_open(&ws, &"no display", &mut async_cx));
    let notice = w
        .update(cx, |ws, _, _| ws.notice.text().map(str::to_owned))
        .unwrap();
    assert_eq!(notice.as_deref(), Some("Cannot open a window: no display"));
    w.update(cx, |_, window, _| window.remove_window()).unwrap();
    cx.run_until_parked();
    // The window is gone: told on stderr, not lost silently.
    assert!(!tell_cannot_open(&ws, &"no display", &mut async_cx));
}

#[gpui_kit::test]
fn opens_files_as_tabs_and_reuses_an_open_one(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
    let w = workspace(cx, p.clone());
    assert_eq!(names(cx, w), ["a.md", "b.md"]);
    w.update(cx, |ws, window, cx| {
        assert_eq!(ws.active, 1);
        // The same file by another spelling switches to its tab.
        let other = p[0].parent().unwrap().join(".").join("a.md");
        ws.open_path(other, window, cx);
        assert_eq!(ws.active, 0);
        assert_eq!(ws.tabs.len(), 2);
    })
    .unwrap();
}

#[gpui_kit::test]
fn an_opened_file_replaces_a_pristine_untitled_tab(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
    let w = workspace(cx, vec![]);
    assert_eq!(names(cx, w), ["Untitled.md"]);
    w.update(cx, |ws, window, cx| ws.open_path(p[0].clone(), window, cx))
        .unwrap();
    assert_eq!(names(cx, w), ["a.md"]);
    // A typed-in untitled tab stays.
    w.update(cx, |ws, window, cx| ws.add_tab(None, window, cx))
        .unwrap();
    type_in(cx, w, 1, "x");
    w.update(cx, |ws, window, cx| ws.open_path(p[1].clone(), window, cx))
        .unwrap();
    assert_eq!(names(cx, w), ["a.md", "Untitled.md", "b.md"]);
}

#[gpui_kit::test]
fn closing_tabs_and_the_last_one_closes_the_window(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b"), ("c.md", "c")]);
    let w = workspace(cx, p);
    w.update(cx, |ws, window, cx| {
        ws.activate(2, window, cx);
        ws.close_tab(0, window, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(names(cx, w), ["b.md", "c.md"]);
    w.update(cx, |ws, window, cx| {
        ws.cycle(1, window, cx);
        assert_eq!(ws.active, 0, "wraps around");
        ws.cycle(-1, window, cx);
        assert_eq!(ws.active, 1);
        ws.close_tab(1, window, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(names(cx, w), ["b.md"]);
    w.update(cx, |ws, window, cx| ws.close_tab(0, window, cx))
        .unwrap();
    cx.run_until_parked();
    assert!(w.update(cx, |_, _, _| ()).is_err(), "window closed");
}

#[gpui_kit::test]
fn closing_the_window_asks_each_dirty_tab_until_one_is_kept(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b"), ("c.md", "c")]);
    let w = workspace(cx, p.clone());
    type_in(cx, w, 0, "x");
    type_in(cx, w, 2, "z");
    let closes = w
        .update(cx, |ws, window, cx| ws.should_close(window, cx))
        .unwrap();
    assert!(!closes);
    assert!(cx.pending_prompt().unwrap().0.contains("a.md"));
    cx.simulate_prompt_answer("Don't Save");
    cx.run_until_parked();
    // a.md is gone; c.md is asked next.
    assert!(cx.pending_prompt().unwrap().0.contains("c.md"));
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(names(cx, w), ["b.md", "c.md"]);
    w.update(cx, |ws, _, _| assert!(!ws.closing_window))
        .unwrap();
    assert_eq!(fs::read(&p[0]).unwrap(), b"a");
    // Again, saving this time: the window closes once nothing is Dirty.
    w.update(cx, |ws, window, cx| ws.should_close(window, cx))
        .unwrap();
    cx.simulate_prompt_answer("Save");
    cx.run_until_parked();
    assert_eq!(fs::read(&p[2]).unwrap(), b"zc");
    assert!(w.update(cx, |_, _, _| ()).is_err(), "window closed");
}

#[gpui_kit::test]
fn a_clean_window_closes_without_asking(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
    let w = workspace(cx, p);
    let closes = w
        .update(cx, |ws, window, cx| ws.should_close(window, cx))
        .unwrap();
    assert!(closes);
    assert!(!cx.has_pending_prompt());
}

#[gpui_kit::test]
fn key_bindings_install_and_dispatch(cx: &mut TestAppContext) {
    cx.update(super::bind_keys);
    let w = workspace(cx, vec![]);
    let cx = &mut gpui_kit::VisualTestContext::from_window(w.into(), cx);
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-n"
    } else {
        "ctrl-n"
    });
    cx.simulate_keystrokes("ctrl-pageup");
    let (n, active) = w.update(cx, |ws, _, _| (ws.tabs.len(), ws.active)).unwrap();
    assert_eq!((n, active), (2, 0));
}

// Regression tests from the Neon review.

fn id_of(cx: &mut TestAppContext, w: WindowHandle<Workspace>, i: usize) -> gpui_kit::EntityId {
    w.update(cx, |ws, _, _| ws.tabs[i].id).unwrap()
}

#[gpui_kit::test]
fn closing_the_window_while_a_tab_asks_continues_after_it(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b"), ("c.md", "c")]);
    let w = workspace(cx, p);
    type_in(cx, w, 0, "x");
    type_in(cx, w, 1, "y");
    w.update(cx, |ws, window, cx| ws.close_tab(1, window, cx))
        .unwrap();
    assert!(cx.pending_prompt().unwrap().0.contains("b.md"));
    // Window close and other tab closes wait for b.md's answer.
    w.update(cx, |ws, window, cx| {
        assert!(!ws.should_close(window, cx));
        ws.close_tab(2, window, cx);
        ws.close_tab(0, window, cx);
    })
    .unwrap();
    assert!(cx.pending_prompt().unwrap().0.contains("b.md"));
    assert_eq!(names(cx, w), ["a.md", "b.md", "c.md"]);
    cx.simulate_prompt_answer("Don't Save");
    cx.run_until_parked();
    assert!(cx.pending_prompt().unwrap().0.contains("a.md"));
    cx.simulate_prompt_answer("Don't Save");
    cx.run_until_parked();
    assert!(w.update(cx, |_, _, _| ()).is_err(), "window closed");
}

#[gpui_kit::test]
fn keeping_the_asking_tab_stops_the_window_close(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
    let w = workspace(cx, p);
    type_in(cx, w, 0, "x");
    type_in(cx, w, 1, "y");
    w.update(cx, |ws, window, cx| {
        ws.close_tab(1, window, cx);
        ws.should_close(window, cx);
    })
    .unwrap();
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    w.update(cx, |ws, _, _| {
        assert!(!ws.closing_window);
        assert_eq!(ws.prompting, None);
    })
    .unwrap();
    assert_eq!(names(cx, w), ["a.md", "b.md"]);
}

#[gpui_kit::test]
fn a_stale_close_click_never_closes_another_tab(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b"), ("c.md", "c")]);
    let w = workspace(cx, p);
    let a = id_of(cx, w, 0);
    w.update(cx, |ws, window, cx| ws.close_tab_id(a, window, cx))
        .unwrap();
    cx.run_until_parked();
    // A second click on the same (now gone) close button.
    w.update(cx, |ws, window, cx| ws.close_tab_id(a, window, cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(names(cx, w), ["b.md", "c.md"]);
}

#[gpui_kit::test]
fn one_new_file_by_two_spellings_is_one_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("new.md");
    let dotted = dir.path().join(".").join("new.md");
    let w = workspace(cx, vec![plain, dotted]);
    assert_eq!(names(cx, w), ["new.md"]);
}

#[gpui_kit::test]
fn save_as_onto_a_file_open_in_another_tab_is_refused(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a")]);
    let w = workspace(cx, p.clone());
    w.update(cx, |ws, window, cx| ws.add_tab(None, window, cx))
        .unwrap();
    type_in(cx, w, 1, "other");
    w.update(cx, |ws, window, cx| {
        let e = ws.tabs[1].editor.clone();
        e.update(cx, |e, cx| e.save_as(false, window, cx));
    })
    .unwrap();
    let target = p[0].clone();
    cx.simulate_new_path_selection(move |_| Some(target));
    cx.run_until_parked();
    assert_eq!(fs::read(&p[0]).unwrap(), b"a");
    w.update(cx, |ws, _, cx| {
        let e = ws.tabs[1].editor.read(cx);
        assert_eq!(e.path, None);
        assert!(e.buffer.is_dirty());
        assert!(e.status.text().unwrap().contains("open in another tab"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_closed_tab_frees_its_file(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
    let w = workspace(cx, p.clone());
    assert!(cx
        .update(|cx| crate::lifecycle::editor_for(&p[0], cx))
        .is_some());
    w.update(cx, |ws, window, cx| ws.close_tab(0, window, cx))
        .unwrap();
    cx.run_until_parked();
    assert!(cx
        .update(|cx| crate::lifecycle::editor_for(&p[0], cx))
        .is_none());
    assert!(cx
        .update(|cx| crate::lifecycle::editor_for(&p[1], cx))
        .is_some());
}

#[gpui_kit::test]
fn the_tab_header_follows_name_and_dirty_state(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a")]);
    let w = workspace(cx, p);
    type_in(cx, w, 0, "x");
    cx.run_until_parked();
    w.update(cx, |ws, _, _| {
        assert_eq!(ws.tabs[0].header, ("a.md".into(), true))
    })
    .unwrap();
}

#[gpui_kit::test]
fn opening_a_file_keeps_an_untitled_tab_that_is_saving(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a")]);
    let w = workspace(cx, vec![]);
    w.update(cx, |ws, window, cx| {
        let e = ws.tabs[0].editor.clone();
        e.update(cx, |e, _| e.saving_as = true);
        ws.open_path(p[0].clone(), window, cx);
    })
    .unwrap();
    assert_eq!(names(cx, w), ["Untitled.md", "a.md"]);
}

#[gpui_kit::test]
fn a_window_with_an_open_dialog_up_is_not_pristine(cx: &mut TestAppContext) {
    let w = workspace(cx, vec![]);
    w.update(cx, |ws, _, cx| {
        assert!(ws.is_pristine(cx));
        // The dialog's answer will land here; an OS-opened file must not.
        ws.opening = true;
        assert!(!ws.is_pristine(cx));
    })
    .unwrap();
}

/// Issue #66: the window title names the focused Document's file, the
/// status bar shows its path within the Folder, and the window
/// represents its file (the macOS title's Cmd-click menu).
#[gpui_kit::test]
fn the_window_names_the_focused_file_without_its_folders(cx: &mut TestAppContext) {
    use crate::lifecycle::title;
    let (d, _) = files(&[("a.md", "a")]);
    // Opened by a path with `..` (a followed link): the window still
    // represents the file by its absolute, canonical path (Neon).
    fs::create_dir(d.path().join("sub")).unwrap();
    let p = vec![d.path().join("sub").join("..").join("a.md")];
    crate::ribbon::init_for_tests(cx);
    let dir = d.path().to_path_buf();
    let (ws, mut cx) = crate::test_support::open_workspace(cx, Some(dir), p);
    let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
    let file = fs::canonicalize(d.path().join("a.md")).unwrap();
    assert_eq!(
        cx.window_title().as_deref(),
        Some(title("a.md", false).as_str())
    );
    assert_eq!(cx.document_path(), Some(file));
    assert_eq!(e.update(&mut cx, |e, _| e.status_path()), "a.md");
    e.update(&mut cx, |e, cx| {
        e.insert("x", true);
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(
        cx.window_title().as_deref(),
        Some(title("a.md", true).as_str())
    );
    ws.read_with(&cx, |ws, _| assert!(ws.edited, "the close button's dot"));
    // The title is set only when it changes: on macOS each set moves
    // the traffic lights (Neon).
    cx.update(|window, cx| {
        assert!(!crate::title_window(window, &title("a.md", true), cx));
        assert!(crate::title_window(window, &title("b.md", false), cx));
        assert!(crate::title_window(window, &title("a.md", true), cx));
    });
    // An Untitled Document represents no file.
    cx.update(|window, cx| ws.update(cx, |ws, cx| ws.add_tab(None, window, cx)));
    cx.run_until_parked();
    assert_eq!(
        cx.window_title().as_deref(),
        Some(title("Untitled.md", false).as_str())
    );
    assert_eq!(cx.document_path(), None);
}

#[gpui_kit::test]
fn open_tabs_follow_a_new_folder(cx: &mut TestAppContext) {
    let (d, p) = files(&[("a.md", "a")]);
    let w = workspace(cx, p);
    w.update(cx, |ws, _, cx| {
        let e = ws.editors().next().unwrap().clone();
        assert_eq!(e.read(cx).images.folder, None);
        ws.set_folder(d.path(), cx);
        let root = std::fs::canonicalize(d.path()).unwrap();
        assert_eq!(e.read(cx).images.folder, Some(root));
    })
    .unwrap();
}

// Folder windows.

fn folder_window(cx: &mut TestAppContext, dir: PathBuf) -> WindowHandle<Workspace> {
    crate::ribbon::init_for_tests(cx);
    let w = cx.add_window(move |window, cx| Workspace::new(Some(dir), vec![], window, cx));
    cx.run_until_parked(); // the tree is read in the background
    w
}

fn tree_names(cx: &mut TestAppContext, w: WindowHandle<Workspace>) -> Vec<String> {
    w.update(cx, |ws, _, _| {
        ws.folder
            .as_ref()
            .unwrap()
            .rows()
            .iter()
            .map(|r| r.entry.name.clone())
            .collect()
    })
    .unwrap()
}

fn click_row(cx: &mut TestAppContext, w: WindowHandle<Workspace>, name: &str) {
    w.update(cx, |ws, window, cx| {
        let rows = ws.folder.as_ref().unwrap().rows();
        let row = rows.iter().find(|r| r.entry.name == name).unwrap().clone();
        ws.open_entry(&row.entry, window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn the_file_tree_hides_and_shows_and_needs_a_folder(cx: &mut TestAppContext) {
    let (d, p) = files(&[("a.md", "a")]);
    crate::ribbon::bind_keys_for_tests(cx);
    let w = folder_window(cx, d.path().to_path_buf());
    let tree = |cx: &mut TestAppContext| {
        w.update(cx, |ws, window, cx| {
            let shown = ws.ribbon.read(cx).view_state().3;
            assert_eq!(shown == Some(true), ws.sidebar(window, cx).is_some());
            shown
        })
        .unwrap()
    };
    assert_eq!(tree(cx), Some(true));
    // The View tab's button and its shortcut dispatch the same Action.
    let mut vcx = gpui_kit::VisualTestContext::from_window(w.into(), cx);
    w.update(&mut vcx, |ws, window, cx| window.focus(&ws.focus, cx))
        .unwrap();
    let m = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    vcx.simulate_keystrokes(&format!("{m}-alt-shift-t"));
    assert_eq!(tree(cx), Some(false));
    w.update(cx, |ws, window, cx| {
        window.dispatch_action(Box::new(crate::ribbon::ToggleFileTree), cx);
        let _ = ws;
    })
    .unwrap();
    assert_eq!(tree(cx), Some(true));
    // A Loose Document's window has no tree to show.
    let loose = workspace(cx, p);
    loose
        .update(cx, |ws, window, cx| {
            ws.toggle_tree(window, cx);
            assert_eq!(ws.ribbon.read(cx).view_state().3, None);
            assert!(ws.sidebar(window, cx).is_none());
        })
        .unwrap();
}

#[gpui_kit::test]
fn a_folder_window_opens_markdown_from_its_tree(cx: &mut TestAppContext) {
    let (d, _) = files(&[("a.md", "a"), ("pic.png", "")]);
    fs::create_dir(d.path().join("sub")).unwrap();
    fs::write(d.path().join("sub/b.md"), "b").unwrap();
    let w = folder_window(cx, d.path().to_path_buf());
    assert_eq!(
        names(cx, w),
        Vec::<String>::new(),
        "no tab until one is chosen"
    );
    assert_eq!(tree_names(cx, w), ["sub", "a.md", "pic.png"]);
    click_row(cx, w, "pic.png");
    assert_eq!(names(cx, w), Vec::<String>::new(), "only Markdown opens");
    click_row(cx, w, "sub");
    assert_eq!(tree_names(cx, w), ["sub", "b.md", "a.md", "pic.png"]);
    click_row(cx, w, "b.md");
    click_row(cx, w, "a.md");
    click_row(cx, w, "b.md");
    assert_eq!(names(cx, w), ["b.md", "a.md"]);
    w.update(cx, |ws, _, _| assert_eq!(ws.active, 0)).unwrap();
}

#[gpui_kit::test]
fn closing_the_last_tab_keeps_a_folder_window(cx: &mut TestAppContext) {
    let (d, _) = files(&[("a.md", "a")]);
    let w = folder_window(cx, d.path().to_path_buf());
    click_row(cx, w, "a.md");
    w.update(cx, |ws, window, cx| ws.close_tab(0, window, cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(names(cx, w), Vec::<String>::new());
    // And the window itself still closes, asking nothing.
    let closes = w
        .update(cx, |ws, window, cx| ws.should_close(window, cx))
        .unwrap();
    assert!(closes);
}

#[gpui_kit::test]
fn closing_a_folder_window_still_asks_about_dirty_tabs(cx: &mut TestAppContext) {
    let (d, p) = files(&[("a.md", "a")]);
    let w = folder_window(cx, d.path().to_path_buf());
    click_row(cx, w, "a.md");
    type_in(cx, w, 0, "x");
    w.update(cx, |ws, window, cx| ws.should_close(window, cx))
        .unwrap();
    cx.simulate_prompt_answer("Don't Save");
    cx.run_until_parked();
    assert!(w.update(cx, |_, _, _| ()).is_err(), "window closed");
    assert_eq!(fs::read(&p[0]).unwrap(), b"a");
}

#[gpui_kit::test]
fn the_tree_follows_the_disk(cx: &mut TestAppContext) {
    let (d, _) = files(&[("a.md", "a")]);
    let w = folder_window(cx, d.path().to_path_buf());
    fs::write(d.path().join("new.md"), "").unwrap();
    fs::remove_file(d.path().join("a.md")).unwrap();
    cx.executor().advance_clock(super::FOLDER_POLL);
    cx.run_until_parked();
    assert_eq!(tree_names(cx, w), ["new.md"]);
}

#[gpui_kit::test]
fn open_folder_uses_this_window_when_it_has_none(cx: &mut TestAppContext) {
    let (d, p) = files(&[("a.md", "a")]);
    let w = workspace(cx, p);
    w.update(cx, |ws, window, cx| ws.open_folder_dialog(window, cx))
        .unwrap();
    let dir = d.path().to_path_buf();
    cx.simulate_path_prompt_response(move |_| Some(vec![dir]));
    cx.run_until_parked();
    assert_eq!(tree_names(cx, w), ["a.md"]);
    assert_eq!(names(cx, w), ["a.md"], "open tabs stay");
}

#[gpui_kit::test]
fn a_file_open_in_another_window_is_shown_there(cx: &mut TestAppContext) {
    let (d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
    let one = workspace(cx, p.clone());
    let two = folder_window(cx, d.path().to_path_buf());
    click_row(cx, two, "a.md");
    cx.run_until_parked();
    assert_eq!(names(cx, two), Vec::<String>::new(), "not opened twice");
    one.update(cx, |ws, _, _| {
        assert_eq!(ws.active, 0, "a.md's tab is shown")
    })
    .unwrap();
    // Once it is closed there, it opens here.
    one.update(cx, |ws, window, cx| ws.close_tab(0, window, cx))
        .unwrap();
    cx.run_until_parked();
    click_row(cx, two, "a.md");
    assert_eq!(names(cx, two), ["a.md"]);
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_file_opened_through_a_symlinked_directory_is_highlighted(cx: &mut TestAppContext) {
    let (d, _) = files(&[]);
    let real = tempfile::tempdir().unwrap();
    fs::write(real.path().join("doc.md"), "x").unwrap();
    std::os::unix::fs::symlink(real.path(), d.path().join("linked")).unwrap();
    let w = folder_window(cx, d.path().to_path_buf());
    click_row(cx, w, "linked");
    click_row(cx, w, "doc.md");
    w.update(cx, |ws, _, _| {
        let rows = ws.folder.as_ref().unwrap().rows();
        let row = rows.iter().find(|r| r.entry.name == "doc.md").unwrap();
        assert_eq!(ws.tabs[ws.active].key.as_ref(), Some(&row.entry.key));
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_grid_picker_inserts_the_table_hovered(cx: &mut TestAppContext) {
    use gpui_kit::Modifiers;
    let (_d, p) = files(&[("a.md", "para\n")]);
    crate::ribbon::init_for_tests(cx);
    crate::ribbon::bind_keys_for_tests(cx);
    let (ws, mut vcx) = crate::test_support::open_workspace(cx, None, p);
    let (ribbon, editor) = ws.read_with(&vcx, |ws, _| {
        (ws.ribbon.clone(), ws.active_editor().cloned().unwrap())
    });
    editor.update(&mut vcx, |e, _| e.move_to(4, false, false));
    ribbon.update(&mut vcx, |r, cx| {
        r.show_tab(crate::ribbon::RibbonTab::Insert, cx);
        r.picker_open = true;
        cx.notify();
    });
    vcx.run_until_parked();
    let cell = vcx.debug_bounds("picker-3x2").expect("the grid is shown");
    vcx.simulate_mouse_move(cell.center(), None, Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(ribbon.read_with(&vcx, |r, _| r.pick()), (3, 2));
    vcx.simulate_click(cell.center(), Modifiers::none());
    vcx.run_until_parked();
    editor.update(&mut vcx, |e, _| {
        assert_eq!(
            e.buffer.text(),
            "para\n\n| Column 1 | Column 2 |\n| -------- | -------- |\n|          |          |\n|          |          |\n"
        );
        assert_eq!(e.selected_text(), "Column 1");
        e.undo();
        assert_eq!(e.buffer.text(), "para\n");
    });
    assert!(!ribbon.read_with(&vcx, |r, _| r.picker_open));
    // Another tab closes the picker; so does the Ribbon turning off.
    ribbon.update(&mut vcx, |r, cx| {
        r.show_tab(crate::ribbon::RibbonTab::Insert, cx);
        r.picker_open = true;
        r.show_tab(crate::ribbon::RibbonTab::Home, cx);
        assert!(!r.picker_open);
        r.show_tab(crate::ribbon::RibbonTab::Insert, cx);
        r.picker_open = true;
        r.refresh(None, cx);
        assert!(!r.picker_open);
    });
}

/// A Root window around a Workspace, as the app opens one.
fn root_window(
    cx: &mut TestAppContext,
    folder: Option<PathBuf>,
    paths: Vec<PathBuf>,
) -> (gpui_kit::Entity<Workspace>, gpui_kit::VisualTestContext) {
    use gpui_kit::AppContext as _;
    crate::ribbon::init_for_tests(cx);
    crate::ribbon::bind_keys_for_tests(cx);
    let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
    let keep = slot.clone();
    let w = cx.add_window(move |window, cx| {
        let ws = cx.new(|cx| Workspace::new(folder, paths, window, cx));
        *keep.borrow_mut() = Some(ws.clone());
        gpui_kit::base::Root::new(ws, window, cx)
    });
    let ws = slot.borrow().clone().unwrap();
    let vcx = gpui_kit::VisualTestContext::from_window(w.into(), cx);
    vcx.run_until_parked();
    (ws, vcx)
}

/// An empty Folder's window says so, with the Critter, and its buttons
/// run what their shortcuts run.
#[gpui_kit::test]
fn an_empty_folder_shows_its_empty_state(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    use gpui_kit::Modifiers;
    let d = tempfile::tempdir().unwrap();
    let (ws, mut vcx) = root_window(cx, Some(d.path().to_path_buf()), vec![]);
    ws.read_with(&vcx, |ws, _| {
        assert!(ws.tabs.is_empty());
        assert!(ws.folder.as_ref().unwrap().is_empty());
    });
    // Nothing to go to in an empty Folder.
    assert!(vcx
        .update(|w, _| w.try_find_by_label("Go to File"))
        .is_none());
    let new = vcx.update(|w, _| w.find_by_label("New File"));
    vcx.simulate_click(new.bounds().center(), Modifiers::none());
    vcx.run_until_parked();
    assert_eq!(ws.read_with(&vcx, |ws, _| ws.tabs.len()), 1);

    // A Folder with files, and no tab open, offers the Quick Switcher.
    fs::write(d.path().join("a.md"), "a").unwrap();
    let (ws, mut vcx) = root_window(cx, Some(d.path().to_path_buf()), vec![]);
    assert!(!ws.read_with(&vcx, |ws, _| ws.folder.as_ref().unwrap().is_empty()));
    let go = vcx.update(|w, _| w.find_by_label("Go to File"));
    vcx.simulate_click(go.bounds().center(), Modifiers::none());
    vcx.run_until_parked();
    assert!(ws.read_with(&vcx, |ws, _| ws.overlay.is_some()));
}

/// The Ribbon spans the window over the file tree and the Outline,
/// and with no table at the caret nothing is kept for Table Tools.
#[gpui_kit::test]
fn the_ribbon_spans_the_window_over_both_sidebars(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("a.md"), "# A\n").unwrap();
    let (ws, mut vcx) = root_window(
        cx,
        Some(d.path().to_path_buf()),
        vec![d.path().join("a.md")],
    );
    vcx.dispatch_action(crate::ribbon::ToggleOutline);
    vcx.run_until_parked();
    assert!(ws.read_with(&vcx, |ws, _| ws.outline.shown && !ws.tree.hidden));
    let width = vcx.update(|w, _| w.viewport_size().width);
    let home = vcx.debug_bounds("ribbon-tab-Home").unwrap();
    let view = vcx.debug_bounds("ribbon-tab-View").unwrap();
    let bold = vcx.debug_bounds("face-Bold").unwrap();
    let about = vcx.update(|w, _| w.find_by_label("About MarkAround").bounds());
    let tree = vcx.debug_bounds("folder-tree").unwrap();
    // Over the tree on the left, and the Outline on the right.
    assert!(home.left() < tree.right(), "{home:?} {tree:?}");
    assert!(tree.top() >= home.bottom());
    assert!(about.right() > width - gpui_kit::px(60.));
    // The Home tab's commands follow the View tab with only the
    // separator between.
    assert!(bold.left() - view.right() < gpui_kit::px(30.));
}

/// Save and Save As from elsewhere in the window (the menu bar with the
/// file tree focused) act on the active Document; not while an
/// overlay is up. Minimize and Zoom are the window's.
#[gpui_kit::test]
fn save_from_outside_the_document_saves_the_active_one(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "hello")]);
    let path = p[0].clone();
    let (ws, mut vcx) = root_window(cx, None, p);
    vcx.update(|window, _| window.activate_window());
    let e = ws.read_with(&vcx, |ws, _| ws.active_editor().cloned().unwrap());
    e.update(&mut vcx, |e, _| {
        e.move_to(5, false, false);
        e.insert("!", true);
    });
    let away = ws.read_with(&vcx, |ws, _| ws.focus.clone());
    vcx.update(|window, cx| window.focus(&away, cx));
    vcx.run_until_parked();
    for a in [
        Box::new(crate::app_menu::Minimize) as Box<dyn gpui_kit::Action>,
        Box::new(crate::app_menu::Zoom),
        Box::new(crate::edit::Save),
        Box::new(crate::edit::SaveAs),
    ] {
        assert!(
            vcx.update(|window, cx| window.is_action_available(a.as_ref(), cx)),
            "{}",
            a.name()
        );
    }
    // An overlay up: nothing.
    vcx.update(|window, cx| window.dispatch_action(Box::new(crate::overlay::CommandPalette), cx));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.dispatch_action(Box::new(crate::edit::Save), cx));
    vcx.run_until_parked();
    assert_eq!(fs::read_to_string(&path).unwrap(), "hello");
    vcx.simulate_keystrokes("escape");
    vcx.update(|window, cx| window.focus(&away, cx));
    vcx.run_until_parked();
    vcx.update(|window, cx| window.dispatch_action(Box::new(crate::edit::Save), cx));
    vcx.run_until_parked();
    assert_eq!(fs::read_to_string(&path).unwrap(), "hello!");
    assert!(!e.read_with(&vcx, |e, _| e.buffer.is_dirty()));
}

/// Cmd/Ctrl+S pressed in the Find Bar's field saves the active
/// Document, and Cmd/Ctrl+Shift+S there asks where: the keys are the
/// window's, not only the Editor's. In the Document, Save is still the
/// Editor's own.
#[gpui_kit::test]
fn the_save_keys_work_from_the_find_bar(cx: &mut TestAppContext) {
    use gpui_kit::Action as _;
    let (_d, p) = files(&[("a.md", "foo bar")]);
    let path = p[0].clone();
    let (ws, mut vcx) = root_window(cx, None, p);
    vcx.update(|_, cx| crate::bind_all_keys(cx));
    vcx.update(|window, _| window.activate_window());
    let m = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    let e = ws.read_with(&vcx, |ws, _| ws.active_editor().cloned().unwrap());
    e.update(&mut vcx, |e, _| {
        e.move_to(7, false, false);
        e.insert("!", true);
    });
    vcx.simulate_keystrokes(&format!("{m}-f"));
    vcx.run_until_parked();
    let bar = ws.read_with(&vcx, |ws, _| ws.find_bar().cloned().unwrap());
    let (query, _) = bar.read_with(&vcx, |b, _| b.fields_for_tests());
    assert!(
        vcx.update(|window, cx| {
            use gpui_kit::Focusable as _;
            query.read(cx).focus_handle(cx).is_focused(window)
        }),
        "the Find Bar's field has the keyboard"
    );
    let fired: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>> = Default::default();
    let log = fired.clone();
    let _watch = vcx.update(|_, cx| {
        cx.observe_keystrokes(move |ev, _, _| {
            if let Some(a) = &ev.action {
                log.borrow_mut().push(a.name());
            }
        })
    });
    vcx.simulate_keystrokes(&format!("{m}-s"));
    vcx.run_until_parked();
    assert_eq!(fired.borrow().as_slice(), [crate::edit::Save.name()]);
    assert_eq!(fs::read_to_string(&path).unwrap(), "foo bar!");
    assert!(!e.read_with(&vcx, |e, _| e.buffer.is_dirty()));
    // Save As asks where, and writes there.
    let copy = path.with_file_name("b.md");
    vcx.simulate_keystrokes(&format!("{m}-shift-s"));
    vcx.run_until_parked();
    let to = copy.clone();
    vcx.simulate_new_path_selection(move |_| Some(to));
    vcx.run_until_parked();
    assert_eq!(fs::read_to_string(&copy).unwrap(), "foo bar!");
    // From the Document, Save is the Editor's own, and runs once.
    e.update_in(&mut vcx, |e, window, cx| {
        e.insert("?", true);
        let focus = e.view.focus.clone();
        window.focus(&focus, cx);
    });
    vcx.run_until_parked();
    fired.borrow_mut().clear();
    vcx.simulate_keystrokes(&format!("{m}-s"));
    vcx.run_until_parked();
    assert_eq!(fired.borrow().as_slice(), [crate::edit::Save.name()]);
    assert_eq!(fs::read_to_string(&copy).unwrap(), "foo bar!?");
}

/// With no window open (macOS), New File opens one; Minimize and Zoom
/// have no window to act on, so the menu greys them out.
#[gpui_kit::test]
fn new_file_with_no_window_opens_one(cx: &mut TestAppContext) {
    crate::ribbon::init_for_tests(cx);
    cx.update(crate::app_menu::init);
    assert!(cx.update(|cx| cx.windows().is_empty()));
    for a in [
        Box::new(crate::app_menu::Minimize) as Box<dyn gpui_kit::Action>,
        Box::new(crate::app_menu::Zoom),
    ] {
        assert!(!cx.update(|cx| cx.is_action_available(a.as_ref())));
    }
    for a in [
        Box::new(super::NewFile) as Box<dyn gpui_kit::Action>,
        Box::new(super::OpenFile),
        Box::new(super::OpenFolder),
    ] {
        assert!(cx.update(|cx| cx.is_action_available(a.as_ref())));
    }
    cx.update(|cx| cx.dispatch_action(&super::NewFile));
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);
    // New Window opens another, whatever is open.
    cx.update(|cx| cx.dispatch_action(&super::NewWindow));
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.windows().len()), 2);
}

/// Open File and Open Folder from the menu bar over a dialog (About)
/// show no Open panel: the dialog has the keyboard, so the app-wide
/// handler takes them, and the panel would cover the dialog.
#[gpui_kit::test]
fn the_menu_bars_open_does_not_go_over_a_dialog(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let (_d, p) = files(&[("a.md", "hello")]);
    let (_ws, mut vcx) = root_window(cx, None, p);
    vcx.update(|_, cx| crate::app_menu::init(cx));
    vcx.update(crate::about::open);
    vcx.run_until_parked();
    assert!(vcx.update(|w, cx| w.has_active_dialog(cx)));
    for a in [
        Box::new(super::OpenFile) as Box<dyn gpui_kit::Action>,
        Box::new(super::OpenFolder),
    ] {
        vcx.update(|window, cx| window.dispatch_action(a.boxed_clone(), cx));
        vcx.run_until_parked();
        assert!(!vcx.did_prompt_for_paths(), "{}", a.name());
        // Nor straight from the app, as the menu bar's item runs it.
        vcx.update(|_, cx| cx.dispatch_action(a.as_ref()));
        vcx.run_until_parked();
        assert!(!vcx.did_prompt_for_paths(), "{}", a.name());
    }
}

/// A Workspace's Open File and Open Folder wait while a dialog or a
/// "Save changes?" is up, as Save does.
#[gpui_kit::test]
fn a_workspaces_open_waits_for_a_dialog_or_save_changes(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "hello")]);
    let (ws, mut vcx) = root_window(cx, None, p);
    vcx.update(crate::about::open);
    vcx.run_until_parked();
    ws.update_in(&mut vcx, |ws, window, cx| {
        ws.open_dialog(window, cx);
        ws.open_folder_dialog(window, cx);
    });
    vcx.run_until_parked();
    assert!(!vcx.did_prompt_for_paths(), "over a dialog");
    vcx.update(|window, cx| {
        use gpui_kit::component::WindowExt as _;
        window.close_dialog(cx)
    });
    vcx.run_until_parked();
    let id = ws.read_with(&vcx, |ws, _| ws.tabs[0].id);
    ws.update_in(&mut vcx, |ws, window, cx| {
        ws.prompting = Some(id);
        ws.open_dialog(window, cx);
        ws.open_folder_dialog(window, cx);
    });
    vcx.run_until_parked();
    assert!(!vcx.did_prompt_for_paths(), "over a Save changes?");
    ws.update_in(&mut vcx, |ws, window, cx| {
        ws.prompting = None;
        ws.open_dialog(window, cx);
    });
    vcx.run_until_parked();
    assert!(vcx.did_prompt_for_paths(), "once nothing is up");
}

/// One Open panel at a time, app-wide: GPUI's is not modal, so Open
/// again (from the menu bar with no window, or from a window) while one
/// is up stacks nothing; once it answers, Open asks again.
#[gpui_kit::test]
fn only_one_open_panel_is_up_at_a_time(cx: &mut TestAppContext) {
    crate::ribbon::init_for_tests(cx);
    cx.update(crate::app_menu::init);
    for _ in 0..3 {
        cx.update(|cx| cx.dispatch_action(&super::OpenFile));
    }
    cx.update(|cx| cx.dispatch_action(&super::OpenFolder));
    cx.run_until_parked();
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    assert!(!cx.did_prompt_for_paths(), "only the first asked");
    cx.update(|cx| cx.dispatch_action(&super::OpenFolder));
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths(), "the answer let the next one ask");
    // A window's Open waits for the app's panel too.
    let (_d, p) = files(&[("a.md", "hello")]);
    let (ws, mut vcx) = root_window(cx, None, p);
    ws.update_in(&mut vcx, |ws, window, cx| ws.open_dialog(window, cx));
    vcx.run_until_parked();
    vcx.simulate_path_prompt_response(|_| None);
    vcx.run_until_parked();
    assert!(
        !vcx.did_prompt_for_paths(),
        "the window's Open stacked none"
    );
    ws.update_in(&mut vcx, |ws, window, cx| ws.open_dialog(window, cx));
    vcx.run_until_parked();
    assert!(vcx.did_prompt_for_paths());
}

/// The Action `keys` runs in `bindings`, the last binding winning as in
/// dispatch.
fn bound_to(bindings: &[gpui_kit::KeyBinding], keys: String) -> Option<&'static str> {
    let norm = |k: &gpui_kit::Keystroke| format!("{:?} {}", k.modifiers, k.key);
    let want = norm(&gpui_kit::Keystroke::parse(keys.leak()).unwrap());
    bindings
        .iter()
        .filter(|b| matches!(b.keystrokes(), [k] if norm(k.inner()) == want))
        .map(|b| b.action().name())
        .next_back()
}

/// Cmd+Shift+] and [ are the Mac's next and previous tab (#146); GPUI
/// reports them as the characters they type. Nothing else gets them.
#[test]
fn the_macs_tab_keys_switch_tabs_on_macos_only() {
    use gpui_kit::Action as _;
    let mac = super::key_bindings(true);
    assert_eq!(bound_to(&mac, "cmd-}".into()), Some(super::NextTab.name()));
    assert_eq!(bound_to(&mac, "cmd-{".into()), Some(super::PrevTab.name()));
    let other = super::key_bindings(false);
    assert_eq!(bound_to(&other, "cmd-}".into()), None);
    assert_eq!(bound_to(&other, "cmd-{".into()), None);
}

/// The OS and VS Code scheme, with macOS's modifiers and with Windows'
/// and Linux's: Cmd/Ctrl+O opens a file, +Shift+O a Folder, +P is the
/// Quick Switcher and +Shift+P the Command Palette. Obsidian's old keys
/// run nothing else, and Cmd/Ctrl+Alt+Shift+O is free.
#[test]
fn the_open_and_overlay_keys_follow_the_os_scheme() {
    use gpui_kit::Action as _;
    for (mac, m) in [(true, "cmd"), (false, "ctrl")] {
        let b = super::key_bindings(mac);
        let at = |keys: &str| bound_to(&b, format!("{m}-{keys}"));
        assert_eq!(at("o"), Some(super::OpenFile.name()), "{m}");
        assert_eq!(at("shift-o"), Some(super::OpenFolder.name()), "{m}");
        assert_eq!(at("p"), Some(crate::overlay::QuickSwitcher.name()), "{m}");
        assert_eq!(
            at("shift-p"),
            Some(crate::overlay::CommandPalette.name()),
            "{m}"
        );
        assert_eq!(at("alt-shift-o"), None, "{m}");
        // The other platform's modifier binds none of them.
        let other = if mac { "ctrl" } else { "cmd" };
        for keys in ["o", "shift-o", "p", "shift-p"] {
            assert_eq!(
                bound_to(&b, format!("{other}-{keys}")),
                None,
                "{other}-{keys}"
            );
        }
    }
}

/// Pressed in a window, from the Document, each key dispatches its
/// Action, and the old Open Folder key nothing.
#[gpui_kit::test]
fn the_open_and_overlay_keys_dispatch_their_actions(cx: &mut TestAppContext) {
    use gpui_kit::Action as _;
    let (_d, p) = files(&[("a.md", "hello")]);
    let (ws, mut vcx) = root_window(cx, None, p);
    // Every binding, so an Editor or Ribbon key shadowing these fails.
    vcx.update(|_, cx| crate::bind_all_keys(cx));
    let fired: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>> = Default::default();
    let log = fired.clone();
    let _watch = vcx.update(|_, cx| {
        cx.observe_keystrokes(move |ev, _, _| {
            if let Some(a) = &ev.action {
                log.borrow_mut().push(a.name());
            }
        })
    });
    let editor = ws.read_with(&vcx, |ws, _| ws.active_editor().cloned().unwrap());
    let m = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    for (keys, action) in [
        ("o", Some(super::OpenFile.name())),
        ("shift-o", Some(super::OpenFolder.name())),
        ("p", Some(crate::overlay::QuickSwitcher.name())),
        ("shift-p", Some(crate::overlay::CommandPalette.name())),
        ("alt-shift-o", None),
    ] {
        ws.update_in(&mut vcx, |ws, window, cx| {
            ws.close_overlay(window, cx);
            let focus = editor.read(cx).view.focus.clone();
            window.focus(&focus, cx);
        });
        vcx.run_until_parked();
        fired.borrow_mut().clear();
        vcx.simulate_keystrokes(&format!("{m}-{keys}"));
        vcx.run_until_parked();
        assert_eq!(fired.borrow().first().copied(), action, "{m}-{keys}");
    }
}

/// Each pane has its own status bar, slim, under its Document.
#[gpui_kit::test]
fn each_pane_has_a_status_bar_under_its_document(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "hello")]);
    let (ws, mut vcx) = root_window(cx, None, p);
    ws.update_in(&mut vcx, |ws, window, cx| {
        ws.split(super::SplitAxis::Right, window, cx)
    });
    vcx.run_until_parked();
    let views = ws.read_with(&vcx, |ws, _| {
        [ws.tabs[0].view, ws.other.as_ref().unwrap().tabs[0].view]
    });
    let mut lefts = vec![];
    for v in views {
        let doc = vcx.debug_bounds(format!("document-{v:?}").leak()).unwrap();
        let bar = vcx
            .debug_bounds(format!("status-bar-{v:?}").leak())
            .unwrap();
        assert!(bar.top() >= doc.bottom());
        assert_eq!(bar.left(), doc.left());
        assert!(bar.size.height < gpui_kit::px(24.), "slim: {bar:?}");
        lefts.push(bar.left());
    }
    assert_ne!(lefts[0], lefts[1], "one in each pane");
}

/// The remote images bar is one row, and its × hides it for that
/// Document, which keeps its images blocked; opened again, it shows
/// the bar again.
#[gpui_kit::test]
fn the_remote_images_bar_closes_until_the_document_reopens(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    use gpui_kit::Modifiers;
    let (_d, p) = files(&[("a.md", "![far](https://example.com/far.png)\n")]);
    let (ws, mut vcx) = root_window(cx, None, p.clone());
    let bar = |vcx: &mut gpui_kit::VisualTestContext| {
        vcx.update(|w, _| {
            w.try_find_by_label("Load remote images")
                .map(|b| b.bounds())
        })
    };
    let load = bar(&mut vcx).expect("the bar");
    let close = vcx.update(|w, _| w.find_by_label("Close the remote images bar").bounds());
    assert_eq!(load.center().y, close.center().y, "one row");
    vcx.simulate_click(close.center(), Modifiers::none());
    vcx.run_until_parked();
    assert!(bar(&mut vcx).is_none());
    let e = ws.read_with(&vcx, |ws, _| ws.active_editor().cloned().unwrap());
    assert!(
        e.update(&mut vcx, |e, _| e.blocks_remote()),
        "still blocked"
    );
    // Closed and opened again: the bar is back.
    ws.update_in(&mut vcx, |ws, window, cx| ws.close_tab(0, window, cx));
    vcx.run_until_parked();
    let (_ws, mut vcx) = root_window(cx, None, p);
    assert!(bar(&mut vcx).is_some());
}

/// In a narrow window the remote images bar stays one row: the
/// answers at its end are cut off, never its ×.
#[gpui_kit::test]
fn a_narrow_remote_images_bar_keeps_its_close_button(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let (_d, p) = files(&[("a.md", "![far](https://example.com/far.png)\n")]);
    let (_ws, mut vcx) = root_window(cx, None, p);
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(360.), gpui_kit::px(500.)));
    vcx.run_until_parked();
    let width = vcx.update(|w, _| w.viewport_size().width);
    assert_eq!(width, gpui_kit::px(360.));
    let load = vcx.update(|w, _| w.find_by_label("Load remote images").bounds());
    let close = vcx.update(|w, _| w.find_by_label("Close the remote images bar").bounds());
    assert_eq!(load.center().y, close.center().y, "one row");
    assert!(close.right() <= width, "{close:?}");
    assert!(load.right() <= close.left(), "{load:?} {close:?}");
}

/// Each Pane has its own remote images bar: moving the keyboard between a
/// Pane with one and a Pane without moves neither Document, and the bar's
/// answer is for its own Pane's Document.
#[gpui_kit::test]
fn each_pane_has_its_own_remote_images_bar(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let (_d, p) = files(&[
        ("a.md", "![far](https://example.com/far.png)\n"),
        ("b.md", "plain\n"),
    ]);
    let (ws, mut vcx) = root_window(cx, None, p);
    vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1000.), gpui_kit::px(600.)));
    ws.update_in(&mut vcx, |ws, window, cx| {
        ws.activate(1, window, cx);
        ws.split(super::SplitAxis::Right, window, cx);
        ws.focus_pane(false, window, cx);
        ws.activate(0, window, cx);
    });
    vcx.run_until_parked();
    let views = ws.read_with(&vcx, |ws, _| {
        let other = ws.other.as_ref().unwrap();
        [ws.tabs[0].view, other.tabs[other.active].view]
    });
    let mut tops = vec![];
    for second in [false, true] {
        ws.update_in(&mut vcx, |ws, window, cx| ws.focus_pane(second, window, cx));
        vcx.run_until_parked();
        let bars = vcx.update(|w, _| w.find_all_by_label("Load remote images").len());
        assert_eq!(bars, 1, "second focused: {second}");
        tops.push(views.map(|v| {
            vcx.debug_bounds(format!("document-{v:?}").leak())
                .unwrap()
                .top()
        }));
    }
    assert_eq!(tops[0], tops[1], "nothing moves as focus does");
    let [with, without] = tops[0];
    assert!(with > without, "the bar is in its own Pane only");
}

/// In a window too narrow for both panels the Document keeps its room: the
/// panel asked for last is shown, and the other comes back when there is
/// room.
#[gpui_kit::test]
fn the_panels_give_way_to_the_document(cx: &mut TestAppContext) {
    use gpui_kit::{px, size};
    let (d, p) = files(&[("a.md", "# One\n\n## Two\n")]);
    let (ws, mut vcx) = root_window(cx, Some(d.path().to_path_buf()), p);
    let shown = |ws: &gpui_kit::Entity<Workspace>, vcx: &mut gpui_kit::VisualTestContext| {
        vcx.run_until_parked();
        let on = ws.read_with(vcx, |ws, cx| {
            let drawn = (ws.panels.tree.is_some(), ws.panels.outline.is_some());
            // The Ribbon and the menu show what is drawn.
            let menu = ws.menu_state(cx);
            assert_eq!((menu.tree, menu.outline), drawn);
            let r = ws.ribbon.read(cx);
            assert_eq!((r.view_state().3 == Some(true), r.outline_shown()), drawn);
            drawn
        });
        let v = ws.read_with(vcx, |ws, _| ws.tabs[0].view);
        let doc = vcx.debug_bounds(format!("document-{v:?}").leak()).unwrap();
        assert!(doc.size.width >= px(300.), "{doc:?}");
        on
    };
    vcx.simulate_resize(size(px(1000.), px(600.)));
    ws.update_in(&mut vcx, |ws, window, cx| ws.toggle_outline(window, cx));
    assert_eq!(shown(&ws, &mut vcx), (true, true));
    // The Outline has the keyboard, so the tree goes.
    vcx.simulate_resize(size(px(500.), px(600.)));
    assert_eq!(shown(&ws, &mut vcx), (false, true));
    // Asked for, the tree takes its place, and the keyboard is not left in
    // what went.
    ws.update_in(&mut vcx, |ws, window, cx| ws.toggle_tree(window, cx));
    assert_eq!(shown(&ws, &mut vcx), (true, false));
    ws.update_in(&mut vcx, |ws, window, cx| {
        assert!(!ws.outline.focus.contains_focused(window, cx));
        assert!(!ws.tree.hidden && ws.outline.shown);
    });
    // And back: one press, not two.
    ws.update_in(&mut vcx, |ws, window, cx| ws.toggle_outline(window, cx));
    assert_eq!(shown(&ws, &mut vcx), (false, true));
    vcx.simulate_resize(size(px(1000.), px(600.)));
    assert_eq!(shown(&ws, &mut vcx), (true, true));
    // Turned off, it is off.
    ws.update_in(&mut vcx, |ws, window, cx| ws.toggle_outline(window, cx));
    vcx.simulate_resize(size(px(500.), px(600.)));
    assert_eq!(shown(&ws, &mut vcx), (true, false));
}

/// PRD 4.1: a Document that is read-only says so above its text.
#[gpui_kit::test]
fn a_read_only_document_has_a_banner_above_it(cx: &mut TestAppContext) {
    let (d, _) = files(&[]);
    let p = d.path().join("latin1.md");
    fs::write(&p, b"caf\xe9\n").unwrap();
    let (ws, mut vcx) = root_window(cx, None, vec![p]);
    let v = ws.read_with(&vcx, |ws, _| ws.tabs[0].view);
    let doc = vcx.debug_bounds(format!("document-{v:?}").leak()).unwrap();
    let banner = vcx.debug_bounds("read-only-banner").expect("a banner");
    assert!(banner.bottom() <= doc.top(), "{banner:?} {doc:?}");
}

/// An empty Untitled Document says what to do, until there is text.
#[gpui_kit::test]
fn an_empty_untitled_document_has_a_hint(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("empty.md", "")]);
    let (ws, mut vcx) = root_window(cx, None, vec![]);
    assert!(vcx.debug_bounds("empty-hint").is_some());
    let e = ws.read_with(&vcx, |ws, _| ws.active_editor().cloned().unwrap());
    // It takes no clicks: one on it focuses the Document.
    let at = vcx.debug_bounds("empty-hint").unwrap().center();
    vcx.simulate_click(at, gpui_kit::Modifiers::none());
    assert!(vcx.update(|w, cx| e.read(cx).view.focus.is_focused(w)));
    vcx.simulate_input("a");
    vcx.run_until_parked();
    assert_eq!(e.read_with(&vcx, |e, _| e.buffer.text()), "a");
    assert!(vcx.debug_bounds("empty-hint").is_none());
    // An empty file is not a blank page to start from.
    let (_ws, mut vcx) = root_window(cx, None, p);
    assert!(vcx.debug_bounds("empty-hint").is_none());
}

/// A middle click on a tab closes it, as its × does: a clean one at
/// once, a Dirty one after asking, in either pane. Other buttons don't.
#[gpui_kit::test]
fn a_middle_click_on_a_tab_closes_it(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton};
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b"), ("c.md", "c")]);
    let (ws, mut vcx) = root_window(cx, None, p);
    let click = |vcx: &mut gpui_kit::VisualTestContext, name: &'static str, button| {
        let at = vcx.debug_bounds(name).expect(name);
        // On its name, not its ×.
        let at = gpui_kit::point(at.left() + gpui_kit::px(16.), at.center().y);
        vcx.simulate_mouse_down(at, button, Modifiers::none());
        vcx.simulate_mouse_up(at, button, Modifiers::none());
        vcx.run_until_parked();
    };
    let names = |vcx: &mut gpui_kit::VisualTestContext| {
        ws.read_with(vcx, |ws, _| {
            ws.all_tabs()
                .map(|t| t.header.0.clone())
                .collect::<Vec<_>>()
        })
    };
    click(&mut vcx, "tab-a.md", MouseButton::Right);
    assert_eq!(names(&mut vcx), ["a.md", "b.md", "c.md"]);
    click(&mut vcx, "tab-a.md", MouseButton::Middle);
    assert_eq!(names(&mut vcx), ["b.md", "c.md"]);
    // In the pane without focus, and Dirty: it asks.
    ws.update_in(&mut vcx, |ws, window, cx| {
        let b = ws.tabs[0].editor.clone();
        b.update(cx, |e, _| e.insert("x", true));
        ws.activate(1, window, cx);
        ws.move_tab_to_other_pane(window, cx);
    });
    vcx.run_until_parked();
    click(&mut vcx, "tab-b.md", MouseButton::Middle);
    ws.read_with(&vcx, |ws, _| assert!(ws.prompting.is_some()));
    assert_eq!(names(&mut vcx).len(), 2);
}

/// The + after a pane's tabs opens an Untitled Document there, as
/// New File does in the focused pane.
#[gpui_kit::test]
fn the_plus_after_the_tabs_opens_an_untitled_document(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    use gpui_kit::Modifiers;
    let (_d, p) = files(&[("a.md", "a")]);
    let (ws, mut vcx) = root_window(cx, None, p);
    let plus = vcx.update(|w, _| w.find_by_label("New Tab").bounds());
    vcx.simulate_click(plus.center(), Modifiers::none());
    vcx.run_until_parked();
    let names = ws.read_with(&vcx, |ws, _| {
        ws.tabs
            .iter()
            .map(|t| t.header.0.clone())
            .collect::<Vec<_>>()
    });
    assert_eq!(names, ["a.md", "Untitled.md"]);
    // Split: the left pane's + opens one in the left pane.
    ws.update_in(&mut vcx, |ws, window, cx| {
        ws.split(super::SplitAxis::Right, window, cx)
    });
    vcx.run_until_parked();
    let pluses = vcx.update(|w, _| w.find_all_by_label("New Tab"));
    assert_eq!(pluses.len(), 2);
    let left = pluses
        .iter()
        .min_by_key(|b| b.bounds().left())
        .unwrap()
        .bounds();
    vcx.simulate_click(left.center(), Modifiers::none());
    vcx.run_until_parked();
    ws.read_with(&vcx, |ws, _| {
        assert!(!ws.second_focused, "the left pane");
        assert_eq!(ws.tabs.len(), 3);
    });
}

/// With no Document the Outline panel has nothing to show: shown or
/// hidden, the empty state is the same and no outline appears.
#[gpui_kit::test]
fn the_empty_state_is_the_same_with_the_outline_shown(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("a.md"), "# A\n").unwrap();
    let (ws, mut vcx) = root_window(cx, Some(d.path().to_path_buf()), vec![]);
    let place = |vcx: &mut gpui_kit::VisualTestContext| {
        vcx.update(|w, _| {
            assert!(w.try_find_by_label("Outline").is_none());
            w.find_by_label("Go to File").bounds()
        })
    };
    let hidden = place(&mut vcx);
    vcx.dispatch_action(crate::ribbon::ToggleOutline);
    vcx.run_until_parked();
    assert!(ws.read_with(&vcx, |ws, _| ws.outline.shown));
    assert_eq!(place(&mut vcx), hidden);
    vcx.dispatch_action(crate::ribbon::ToggleOutline);
    vcx.run_until_parked();
    assert!(!ws.read_with(&vcx, |ws, _| ws.outline.shown));
    assert_eq!(place(&mut vcx), hidden);
}

/// The Critter beside the Ribbon opens About MarkAround, whose pages
/// show the licences; a second About while it is up opens nothing.
#[gpui_kit::test]
fn the_about_dialog_opens_and_shows_the_licences(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::test::TestQueryExt as _;
    use gpui_kit::Modifiers;
    let (_d, p) = files(&[("a.md", "a")]);
    let (_ws, mut vcx) = root_window(cx, None, p);
    let about = vcx.update(|w, _| w.find_by_label("About MarkAround"));
    vcx.simulate_click(about.bounds().center(), Modifiers::none());
    vcx.run_until_parked();
    assert!(vcx.update(|w, cx| w.has_active_dialog(cx)));
    vcx.dispatch_action(crate::about::About);
    vcx.run_until_parked();
    let third = vcx.update(|w, _| w.find_by_label("Third-Party Licenses"));
    vcx.simulate_click(third.bounds().center(), Modifiers::none());
    vcx.run_until_parked();
    let back = vcx.update(|w, _| w.find_by_label("Back"));
    assert!(vcx
        .update(|w, _| w.try_find_by_label("Third-Party Licenses"))
        .is_none());
    vcx.simulate_click(back.bounds().center(), Modifiers::none());
    vcx.run_until_parked();
    assert!(vcx
        .update(|w, _| w.try_find_by_label("Apache License 2.0"))
        .is_some());
}

/// About from the app menu with no window open opens one to show it.
#[gpui_kit::test]
fn about_with_no_window_opens_one(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    crate::ribbon::init_for_tests(cx);
    cx.update(crate::app_menu::init);
    cx.update(|cx| cx.dispatch_action(&crate::about::About));
    cx.run_until_parked();
    let windows = cx.update(|cx| cx.windows());
    assert_eq!(windows.len(), 1);
    let shown = windows[0]
        .update(cx, |_, window, cx| window.has_active_dialog(cx))
        .unwrap();
    assert!(shown);
}

/// The Insert tab's pickers open nothing while editing is locked, and
/// the language field lives only while its list is open.
#[gpui_kit::test]
fn locked_pickers_open_nothing(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, VisualTestContext};
    let (_d, p) = files(&[("a.md", "para\n")]);
    crate::ribbon::init_for_tests(cx);
    crate::ribbon::bind_keys_for_tests(cx);
    let (ws, mut vcx) = crate::test_support::open_workspace(cx, None, p);
    let (ribbon, editor) = ws.read_with(&vcx, |ws, _| {
        (ws.ribbon.clone(), ws.active_editor().cloned().unwrap())
    });
    ribbon.update(&mut vcx, |r, cx| {
        r.show_tab(crate::ribbon::RibbonTab::Insert, cx)
    });
    vcx.run_until_parked();
    assert!(!ribbon.read_with(&vcx, |r, _| r.has_lang_input()));
    let click = |vcx: &mut VisualTestContext, id: &'static str| {
        let b = vcx.debug_bounds(id).expect("the button is shown");
        vcx.simulate_click(b.center(), Modifiers::none());
        vcx.run_until_parked();
    };
    let open = |vcx: &mut VisualTestContext| {
        ribbon.read_with(vcx, |r, _| (r.lang_open, r.picker_open, r.has_lang_input()))
    };
    editor.update(&mut vcx, |e, cx| {
        e.toggle_reading_mode();
        cx.notify();
    });
    vcx.run_until_parked();
    assert!(!ribbon.read_with(&vcx, |r, _| r.enabled()));
    click(&mut vcx, "insert-code-block");
    assert_eq!(open(&mut vcx), (false, false, false));
    click(&mut vcx, "insert-table");
    assert_eq!(open(&mut vcx), (false, false, false));
    // Editable again, the code block list opens with its field, which
    // goes when the list closes.
    editor.update(&mut vcx, |e, cx| {
        e.toggle_reading_mode();
        cx.notify();
    });
    vcx.run_until_parked();
    click(&mut vcx, "insert-code-block");
    assert_eq!(open(&mut vcx), (true, false, true));
    ribbon.update(&mut vcx, |r, cx| {
        r.lang_open = false;
        cx.notify();
    });
    vcx.run_until_parked();
    assert_eq!(open(&mut vcx), (false, false, false));
    click(&mut vcx, "insert-table");
    assert_eq!(open(&mut vcx), (false, true, false));
}

// MARK: Split panes

fn pane_names(cx: &mut TestAppContext, w: WindowHandle<Workspace>) -> [Vec<String>; 2] {
    w.update(cx, |ws, _, cx| {
        let names = |second: bool| -> Vec<String> {
            ws.pane_tabs(second)
                .0
                .iter()
                .map(|t| t.editor.read(cx).file_name())
                .collect()
        };
        if ws.is_split() {
            [names(false), names(true)]
        } else {
            [names(false), vec![]]
        }
    })
    .unwrap()
}

#[gpui_kit::test]
fn a_split_shows_one_document_in_two_panes(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "hello")]);
    let w = workspace(cx, p);
    w.update(cx, |ws, window, cx| {
        ws.split(super::SplitAxis::Right, window, cx)
    })
    .unwrap();
    w.update(cx, |ws, window, cx| {
        assert!(ws.is_split() && ws.second_focused);
        let (a, b) = (&ws.tabs[0], &ws.other.as_ref().unwrap().tabs[0]);
        assert_eq!(a.editor, b.editor, "one Editor, one Buffer");
        assert_ne!(a.view, b.view);
        let e = a.editor.read(cx);
        assert_eq!(e.view_id(), a.view, "the focused pane's view is resident");
        assert!(e.view.focus.is_focused(window));
    })
    .unwrap();
    type_in(cx, w, 0, "x");
    cx.run_until_parked();
    w.update(cx, |ws, _, _| {
        assert!(ws.all_tabs().all(|t| t.header == ("a.md".into(), true)));
    })
    .unwrap();
    // Closing it in one pane while the other shows it asks nothing.
    w.update(cx, |ws, window, cx| ws.close_tab(ws.active, window, cx))
        .unwrap();
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt());
    w.update(cx, |ws, _, cx| {
        assert!(!ws.is_split(), "the empty pane closed");
        let e = ws.tabs[0].editor.read(cx);
        assert_eq!((e.view_count(), e.buffer.is_dirty()), (1, true));
        assert_eq!(e.view_id(), ws.tabs[0].view);
    })
    .unwrap();
    // Closing its last view asks, as ever.
    w.update(cx, |ws, window, cx| ws.close_tab(0, window, cx))
        .unwrap();
    cx.run_until_parked();
    assert!(cx.pending_prompt().unwrap().0.contains("a.md"));
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert_eq!(pane_names(cx, w), [vec!["a.md".to_string()], vec![]]);
}

#[gpui_kit::test]
fn open_and_move_act_on_the_focused_pane(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b"), ("c.md", "c")]);
    let w = workspace(cx, p[..2].to_vec());
    w.update(cx, |ws, window, cx| {
        ws.split(super::SplitAxis::Down, window, cx);
        // In the other pane: a second view of it opens here.
        ws.open_path(p[0].clone(), window, cx);
        ws.open_path(p[2].clone(), window, cx);
    })
    .unwrap();
    let s = |v: &[&str]| v.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    assert_eq!(
        pane_names(cx, w),
        [s(&["a.md", "b.md"]), s(&["b.md", "a.md", "c.md"])]
    );
    w.update(cx, |ws, window, cx| {
        let a = ws.tabs[1].editor.clone();
        assert_eq!(a.read(cx).view_count(), 2);
        // Move a.md to the first pane, which has it: its view there stays.
        ws.activate(1, window, cx);
        ws.move_tab_to_other_pane(window, cx);
        assert!(!ws.second_focused, "focus went with the tab");
        assert_eq!(ws.tabs[ws.active].editor, a);
        assert_eq!(a.read(cx).view_count(), 1);
        // And c.md over to the second pane, back through Focus Other Pane.
        ws.focus_pane(true, window, cx);
        let c = ws.tabs.iter().position(|t| t.path.as_ref() == Some(&p[2]));
        ws.activate(c.unwrap(), window, cx);
        ws.move_tab_to_other_pane(window, cx);
    })
    .unwrap();
    assert_eq!(
        pane_names(cx, w),
        [s(&["a.md", "b.md", "c.md"]), s(&["b.md"])]
    );
    // Back to one pane: b.md's two views become one.
    w.update(cx, |ws, window, cx| {
        ws.close_split(window, cx);
        assert!(ws.all_tabs().all(|t| t.editor.read(cx).view_count() == 1));
    })
    .unwrap();
    assert_eq!(pane_names(cx, w), [s(&["a.md", "b.md", "c.md"]), vec![]]);
}

#[gpui_kit::test]
fn closing_the_window_asks_once_for_a_document_in_both_panes(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a")]);
    let w = workspace(cx, p);
    w.update(cx, |ws, window, cx| {
        ws.split(super::SplitAxis::Right, window, cx)
    })
    .unwrap();
    type_in(cx, w, 0, "x");
    w.update(cx, |ws, window, cx| assert!(!ws.should_close(window, cx)))
        .unwrap();
    cx.run_until_parked();
    assert!(cx.pending_prompt().unwrap().0.contains("a.md"));
    cx.simulate_prompt_answer("Don't Save");
    cx.run_until_parked();
    assert!(!cx.has_pending_prompt(), "asked once");
    assert!(w.update(cx, |_, _, _| ()).is_err(), "the window closed");
}

/// Closing the window carries on to the next Dirty Document when the
/// one asking was moved to the other pane meanwhile, and the panes
/// cannot be split, joined or rearranged while it asks.
#[gpui_kit::test]
fn closing_the_window_goes_on_after_the_asking_tab_changes_pane(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
    let w = workspace(cx, p);
    w.update(cx, |ws, window, cx| {
        ws.activate(1, window, cx);
        ws.move_tab_to_other_pane(window, cx);
    })
    .unwrap();
    // a.md alone in the first pane, b.md in the second, focused.
    type_in(cx, w, 0, "x");
    type_in(cx, w, 1, "y");
    w.update(cx, |ws, window, cx| assert!(!ws.should_close(window, cx)))
        .unwrap();
    cx.run_until_parked();
    assert!(cx.pending_prompt().unwrap().0.contains("b.md"));
    let names = |cx: &mut TestAppContext| pane_names(cx, w);
    let before = names(cx);
    w.update(cx, |ws, window, cx| {
        ws.split(super::SplitAxis::Down, window, cx);
        ws.move_tab_to_other_pane(window, cx);
        ws.close_split(window, cx);
        ws.close_from_strip(false, ws.tabs[0].id, window, cx);
        // Focusing the other pane is allowed: the asking tab is there now.
        ws.focus_pane(false, window, cx);
        assert_eq!(ws.split_axis, super::SplitAxis::Right);
    })
    .unwrap();
    assert_eq!(names(cx), before, "nothing moved while it asked");
    cx.simulate_prompt_answer("Don't Save");
    cx.run_until_parked();
    assert!(
        cx.pending_prompt().unwrap().0.contains("a.md"),
        "a.md is asked next"
    );
    cx.simulate_prompt_answer("Don't Save");
    cx.run_until_parked();
    assert!(w.update(cx, |_, _, _| ()).is_err(), "the window closed");
}

/// An Action dispatched after focus moved into the other pane, before
/// the frame that reports the move, acts on the pane focus is in.
#[gpui_kit::test]
fn an_action_right_after_a_focus_move_acts_on_the_focused_pane(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
    let w = workspace(cx, p);
    w.update(cx, |ws, window, cx| {
        ws.activate(1, window, cx);
        ws.move_tab_to_other_pane(window, cx);
    })
    .unwrap();
    // a.md in the first pane, b.md in the second, focused.
    assert_eq!(
        pane_names(cx, w),
        [vec!["a.md".to_string()], vec!["b.md".to_string()]]
    );
    w.update(cx, |ws, window, cx| {
        let a = &ws.other.as_ref().unwrap().tabs[0];
        let focus = a.editor.read(cx).focus_of(a.view).unwrap();
        // As Tab or assistive technology moves it: no Workspace call.
        window.focus(&focus, cx);
        window.dispatch_action(Box::new(super::CloseTab), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(pane_names(cx, w), [vec!["b.md".to_string()], vec![]]);
}

/// A search result opened from another window selects its match in
/// the view that window shows it in, which may not be the view of it
/// that was resident.
#[gpui_kit::test]
fn a_search_result_in_another_window_selects_in_the_view_shown(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "one two\n"), ("c.md", "c"), ("x.md", "x")]);
    let there = workspace(cx, vec![p[0].clone()]);
    there
        .update(cx, |ws, window, cx| {
            ws.split(super::SplitAxis::Right, window, cx);
            ws.open_path(p[1].clone(), window, cx);
            // a.md's first-pane view is resident; the focused second
            // pane shows c.md, with a.md's other view behind it.
            ws.focus_pane(false, window, cx);
            ws.focus_pane(true, window, cx);
        })
        .unwrap();
    let here = workspace(cx, vec![p[2].clone()]);
    let spot = crate::overlay::Spot {
        line: 0,
        range: 4..7,
        matched: "two".into(),
    };
    here.update(cx, |ws, window, cx| {
        ws.open_at(p[0].clone(), spot, window, cx)
    })
    .unwrap();
    cx.run_until_parked();
    there
        .update(cx, |ws, _, cx| {
            let t = &ws.tabs[ws.active];
            let e = t.editor.read(cx);
            assert_eq!(e.view_id(), t.view, "the view shown is resident");
            assert_eq!(e.selected_text(), "two");
        })
        .unwrap();
}

#[gpui_kit::test]
fn a_reveal_finds_a_document_in_the_other_pane(cx: &mut TestAppContext) {
    let (_d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
    let w = workspace(cx, p);
    w.update(cx, |ws, window, cx| {
        ws.activate(0, window, cx);
        ws.move_tab_to_other_pane(window, cx);
        // a.md is alone in the second, focused pane; b.md in the first.
        let b = ws.other.as_ref().unwrap().tabs[0].id;
        assert!(ws.show_editor(b, window, cx));
        assert!(!ws.second_focused);
        assert_eq!(ws.tabs[ws.active].id, b);
    })
    .unwrap();
}

/// The window point mid-way down `line` of view `view` of `editor`, as
/// last painted, a little into its text.
fn point_in_view(
    cx: &mut gpui_kit::VisualTestContext,
    editor: &gpui_kit::Entity<crate::Editor>,
    view: crate::views::ViewId,
    line: usize,
) -> gpui_kit::Point<gpui_kit::Pixels> {
    editor
        .update(cx, |e, _| {
            e.with_view(view, |e| {
                let l = e.view.layout.as_ref().expect("painted");
                let b = l.bounds;
                gpui_kit::point(
                    l.text_left + gpui_kit::px(4.0),
                    b.top() + gpui_kit::px(crate::PAD + crate::LINE_H * (line as f32 + 0.5)),
                )
            })
        })
        .expect("a view of it")
}

/// Files dragged from the OS over the pane without focus, which shows
/// the same Document as the focused one: only that pane shows the drop
/// caret; dropped, the image goes at its drop point, the Markdown file
/// opens in it, it gets focus, and the other view's caret follows the
/// inserted text.
#[gpui_kit::test]
fn a_file_drop_goes_into_the_pane_under_the_pointer(cx: &mut TestAppContext) {
    use gpui_kit::{ExternalPaths, FileDropEvent, VisualTestContext};
    let (d, p) = files(&[("doc.md", "hello\n\nworld\n"), ("other.md", "# other\n")]);
    let img = d.path().join("pic.png");
    fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
    let w = workspace(cx, vec![p[0].clone()]);
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    vcx.run_until_parked();
    // doc.md on both sides; the right pane has focus, its caret on "world".
    let (editor, left, right) = w
        .update(&mut vcx, |ws, window, cx| {
            ws.split(super::SplitAxis::Right, window, cx);
            let (l, r) = (&ws.other.as_ref().unwrap().tabs[0], &ws.tabs[0]);
            r.editor.update(cx, |e, _| {
                assert_eq!(e.view_id(), r.view);
                e.move_to(7, false, false);
            });
            (l.editor.clone(), l.view, r.view)
        })
        .unwrap();
    vcx.run_until_parked();
    let hints = |vcx: &mut VisualTestContext| editor.update(vcx, |e, _| hints_of(e, [left, right]));
    let drag = || ExternalPaths([img.clone(), p[1].clone()].into_iter().collect());

    let at = point_in_view(&mut vcx, &editor, left, 1);
    vcx.simulate_event(FileDropEvent::Entered {
        position: at,
        paths: drag(),
    });
    vcx.simulate_event(FileDropEvent::Pending { position: at });
    assert_eq!(
        hints(&mut vcx),
        [Some(6), None],
        "the pane under the pointer"
    );
    // Over the focused pane instead: the hint moves there.
    let there = point_in_view(&mut vcx, &editor, right, 1);
    vcx.simulate_event(FileDropEvent::Pending { position: there });
    assert_eq!(hints(&mut vcx), [None, Some(6)]);

    vcx.simulate_event(FileDropEvent::Pending { position: at });
    vcx.simulate_event(FileDropEvent::Submit { position: at });
    vcx.run_until_parked();
    let doc = |s: &[&str]| s.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    assert_eq!(
        pane_names(&mut vcx, w),
        [doc(&["doc.md", "other.md"]), doc(&["doc.md"])],
        "opened in the pane dropped on"
    );
    w.update(&mut vcx, |ws, _, _| {
        assert!(!ws.second_focused, "the pane dropped on has focus")
    })
    .unwrap();
    let text = "hello\n\n![pic](pic.png)\n\nworld\n";
    editor.update(&mut vcx, |e, _| {
        assert_eq!(e.buffer.text(), text);
        assert_eq!(e.images_pending, 0);
        let caret = |e: &mut crate::Editor, v| e.with_view(v, |e| (e.view.anchor, e.view.caret));
        let end = text.find(".png)").unwrap() + 5;
        assert_eq!(caret(e, left), Some((end, end)), "after the image");
        let world = text.find("world").unwrap();
        assert_eq!(caret(e, right), Some((world, world)), "still on \"world\"");
        assert_eq!(hints_of(e, [left, right]), [None, None]);
    });
}

fn hints_of(e: &mut crate::Editor, views: [crate::views::ViewId; 2]) -> [Option<usize>; 2] {
    views.map(|v| e.with_view(v, |e| e.view.drop_hint).unwrap())
}

/// Image files pasted in one pane, which loses focus to the other before
/// they are copied: they replace the selection pasted over, in the
/// pane that pasted. One pasted in a view closed meanwhile goes at the
/// caret of the view left.
#[gpui_kit::test]
fn a_paste_lands_in_the_pane_that_pasted(cx: &mut TestAppContext) {
    use gpui_kit::{ClipboardEntry, ClipboardItem, ExternalPaths, Keystroke, VisualTestContext};
    cx.update(crate::bind_editor_keys);
    let (d, p) = files(&[("doc.md", "say hi\n")]);
    let img = d.path().join("pic.png");
    fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
    let w = workspace(cx, p);
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    vcx.run_until_parked();
    let (editor, left, right) = w
        .update(&mut vcx, |ws, window, cx| {
            ws.split(super::SplitAxis::Right, window, cx);
            let (l, r) = (&ws.other.as_ref().unwrap().tabs[0], &ws.tabs[0]);
            r.editor.update(cx, |e, _| e.select_range(4..6));
            (l.editor.clone(), l.view, r.view)
        })
        .unwrap();
    vcx.run_until_parked();
    let ctrl_v = Keystroke::parse(if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    })
    .unwrap();
    let paste = |vcx: &mut VisualTestContext| {
        vcx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                [img.clone()].into_iter().collect(),
            ))],
        });
        // Not run until parked: the copy is still on its way after.
        vcx.dispatch_keystroke(w.into(), ctrl_v.clone());
    };

    // Pasted over "hi" on the right; then the left pane gets focus and
    // its own selection before the copy ends.
    paste(&mut vcx);
    w.update(&mut vcx, |ws, window, cx| {
        ws.focus_pane(false, window, cx);
        let e = ws.tabs[ws.active].editor.clone();
        e.update(cx, |e, _| {
            assert_eq!(e.images_pending, 1, "still copying");
            assert_eq!(e.view_id(), left);
            e.select_range(0..3);
        });
    })
    .unwrap();
    vcx.run_until_parked();
    editor.update(&mut vcx, |e, _| {
        assert_eq!(e.buffer.text(), "say ![pic](pic.png)\n");
        assert_eq!(e.view_id(), left, "focus stays where the user put it");
        assert_eq!(
            (e.view.anchor, e.view.caret),
            (0, 3),
            "the left selection is kept"
        );
        let r = e.with_view(right, |e| (e.view.anchor, e.view.caret));
        assert_eq!(r, Some((19, 19)), "after the image, on the right");
    });

    // Pasted over "say" on the left, whose view then closes: at the
    // caret of the right view, the one left.
    paste(&mut vcx);
    w.update(&mut vcx, |ws, window, cx| {
        ws.close_tab(ws.active, window, cx)
    })
    .unwrap();
    vcx.run_until_parked();
    editor.update(&mut vcx, |e, _| {
        assert_eq!((e.view_count(), e.view_id()), (1, right));
        assert_eq!(e.buffer.text(), "say ![pic](pic.png)![pic](pic.png)\n");
    });
}

/// HTML pasted in one pane of a Document open in two: it goes in at
/// the focused pane's selection, whose caret ends in the pasted
/// table's last cell; the other view's selection follows the inserted
/// text, and a lone caret it carries to the table's last pipe settles
/// into a cell, not on a pipe.
#[gpui_kit::test]
fn html_pastes_in_the_focused_pane_and_the_other_follows(cx: &mut TestAppContext) {
    use gpui_kit::{ClipboardItem, VisualTestContext};
    cx.update(crate::bind_editor_keys);
    let (_d, p) = files(&[("doc.md", "one\n\ntwo")]);
    let w = workspace(cx, p);
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    vcx.run_until_parked();
    let (editor, left, right) = w
        .update(&mut vcx, |ws, window, cx| {
            ws.split(super::SplitAxis::Right, window, cx);
            let (l, r) = (&ws.other.as_ref().unwrap().tabs[0], &ws.tabs[0]);
            (l.editor.clone(), l.view, r.view)
        })
        .unwrap();
    vcx.run_until_parked();
    let table = "<table><tr><th>h</th><th>i</th></tr><tr><td>c</td><td>d</td></tr></table>";
    let md = "| h   | i   |\n| --- | --- |\n| c   | d   |";
    crate::clipboard_html::set_for_test(Some(table));
    let m = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    let cell = |e: &mut crate::Editor| e.cell_cursor().map(|c| (c.row, c.col));

    // The left view selects "one\n\ntw"; the right, focused, pastes
    // after "one".
    editor.update(&mut vcx, |e, _| {
        assert_eq!(e.view_id(), right);
        e.with_view(left, |e| e.select_range(0..7)).unwrap();
        e.select_range(3..3);
    });
    vcx.write_to_clipboard(ClipboardItem::new_string("h i c d".into()));
    vcx.simulate_keystrokes(&format!("{m}-v"));
    vcx.run_until_parked();
    let inserted = 2 + md.len();
    editor.update(&mut vcx, |e, _| {
        assert_eq!(e.buffer.text(), format!("one\n\n{md}\n\ntwo"));
        assert_eq!(e.view_id(), right, "the paste stays in its pane");
        assert_eq!(cell(e), Some((1, 1)), "in the pasting view's last cell");
        let l = e.with_view(left, |e| (e.view.anchor, e.view.caret, cell(e)));
        assert_eq!(l, Some((0, 7 + inserted, None)), "the left one follows");
        e.undo();
    });

    // The left view's caret at the end, where the right one pastes: it
    // is carried past the table, to its last pipe, and settles in its
    // last cell.
    editor.update(&mut vcx, |e, _| {
        assert_eq!(e.buffer.text(), "one\n\ntwo");
        e.with_view(left, |e| e.select_range(8..8)).unwrap();
        e.select_range(8..8);
    });
    vcx.simulate_keystrokes(&format!("{m}-v"));
    vcx.run_until_parked();
    editor.update(&mut vcx, |e, _| {
        assert_eq!(e.buffer.text(), format!("one\n\ntwo\n\n{md}"));
        assert_eq!(cell(e), Some((1, 1)));
        let l = e.with_view(left, |e| (e.view.caret == e.view.anchor, cell(e)));
        assert_eq!(l, Some((true, Some((1, 1)))), "the left one in a cell");
    });
    crate::clipboard_html::set_for_test(None);
}

/// Issue #163: hiding the Ribbon hides the menu that did it, so a Notice
/// names the shortcut that brings it back, and that shortcut does.
#[gpui_kit::test]
fn hiding_the_ribbon_says_how_to_get_it_back(cx: &mut TestAppContext) {
    use crate::ribbon::DisplayMode;
    let (_d, p) = files(&[("a.md", "a")]);
    crate::ribbon::init_for_tests(cx);
    cx.update(crate::bind_all_keys);
    let (ws, mut cx) = crate::test_support::open_workspace(cx, None, p);
    cx.update(|_, cx| DisplayMode::Hidden.choose(cx));
    cx.run_until_parked();
    let said = ws.read_with(&cx, |ws, _| ws.notice.text().map(str::to_owned));
    let said = said.unwrap();
    assert!(said.starts_with("The Ribbon is hidden. "), "{said}");
    let key = if cfg!(target_os = "macos") {
        "⌘"
    } else {
        "Ctrl+"
    };
    assert!(said.contains(key), "{said}");
    cx.update(|_, cx| {
        assert_eq!(DisplayMode::Hidden.next(), DisplayMode::Compact);
        DisplayMode::Compact.choose(cx);
    });
}
