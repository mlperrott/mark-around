//! Files the OS hands us (PRD 4.2 "OS file open"): command-line paths, and
//! on macOS the open-document events Finder sends to a running app.
//!
//! A file inside a Folder already open in a window opens as a tab there (the
//! deepest such Folder wins). Any other file is a Loose Document: it opens
//! as a tab in the window used most recently, whether or not that has a
//! Folder, replacing a lone untitled tab nobody typed in. Only with no
//! window to take it does it get a new one. A file already open anywhere is
//! shown where it is: one Editor per file, app-wide.
//!
//! A second launch of the app hands its paths to the running one over the
//! Agent socket and exits (`agents::claim_at_launch`), so one process
//! keeps the rule on every platform. macOS sends a running app its
//! documents itself.

use crate::lifecycle::{canonical_path, editor_for};
use crate::workspace::{self, Workspace};
use gpui_kit::*;
use markaround_text::journal::Journal;
use std::path::{Path, PathBuf};

/// The app's id for the desktop: the Linux `.desktop` file's name and the
/// Wayland/X11 app id, which is how desktops find its icon and file types.
pub(crate) const APP_ID: &str = "markaround";

/// Open each path as the OS asked. Failures are reported on stderr: there
/// may be no window yet to show them in. Done once every new window has
/// opened.
pub(crate) fn open(paths: Vec<PathBuf>, cx: &mut App) -> Task<()> {
    if paths.is_empty() {
        // No turn of the foreground spent on nothing (a bare cold start).
        return Task::ready(());
    }
    let opening = open_each(paths.clone(), cx);
    cx.spawn(async move |_| {
        for (p, r) in paths.into_iter().zip(opening.await) {
            if let Err(e) = r {
                eprintln!("markaround: could not open {}: {e}", p.display());
            }
        }
    })
}

/// [`open`] in its turn in the window queue, after any window still
/// opening: a file finds the window of a Folder opened just before it.
pub(crate) fn open_in_turn(paths: Vec<PathBuf>, cx: &mut App) {
    crate::window_queue::queued(cx, |cx| open(paths, cx)).detach();
}

/// Open each path as the OS asked, and say how each went, in the order
/// given. Folders open first, so a file named alongside its Folder opens
/// there. Each path waits for the window the one before it opened, so
/// it can open there.
pub(crate) fn open_each(paths: Vec<PathBuf>, cx: &mut App) -> Task<Vec<Result<()>>> {
    if paths.is_empty() {
        return Task::ready(vec![]);
    }
    let mut order: Vec<usize> = (0..paths.len()).collect();
    // Stable: Folders first, otherwise as given.
    order.sort_by_key(|&i| !paths[i].is_dir());
    cx.spawn(async move |cx| {
        let mut results: Vec<Option<Result<()>>> = paths.iter().map(|_| None).collect();
        for i in order {
            let path = paths[i].clone();
            let opening = cx.update(|cx| open_one(path, cx));
            results[i] = Some(opening.await);
        }
        results.into_iter().map(|r| r.unwrap_or(Ok(()))).collect()
    })
}

/// Open one path; a new window has opened once the task is done.
fn open_one(path: PathBuf, cx: &mut App) -> Task<Result<()>> {
    let windows = windows_staying(cx);
    if path.is_dir() {
        let root = canonical_path(&path);
        let open = windows
            .iter()
            .find(|(_, ws)| ws.read(cx).folder_root() == Some(root.as_path()));
        if let Some((h, _)) = open {
            return Task::ready(h.update(cx, |_, window, _| window.activate_window()));
        }
        // A pristine window takes the Folder, as Open Folder would.
        return match pristine_loose_window(&windows, cx) {
            Some((h, ws)) => Task::ready(h.update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| {
                    // Dismiss, then act: no overlay stays up over the change.
                    ws.close_overlay(window, cx);
                    ws.set_folder(&path, cx);
                });
                window.activate_window();
            })),
            None => opened(workspace::open_window(Some(path), vec![], cx), cx),
        };
    }
    if let Some(id) = editor_for(&path, cx) {
        if workspace::reveal(id, cx) {
            return Task::ready(Ok(()));
        }
    }
    let home = folder_window_for(&path, &windows, cx).or_else(|| windows.first().cloned());
    match home {
        Some((h, ws)) => Task::ready(h.update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| ws.open_path(path, window, cx));
            window.activate_window();
        })),
        None => opened(workspace::open_window(None, vec![path], cx), cx),
    }
}

/// Open the Document, of the file `doc` or Untitled, whose unsaved work an
/// earlier launch left in `journal`: where `open` would open that file, but
/// from this journal, whatever the file has become.
pub(crate) fn reopen(doc: Option<PathBuf>, journal: Journal, cx: &mut App) -> Task<()> {
    // The path recorded is canonical: named as the user would, links and
    // images relative to it resolve on Windows too.
    let doc = doc.map(|d| crate::lifecycle::plain(&d));
    if let Some(id) = doc.as_deref().and_then(|d| editor_for(d, cx)) {
        if workspace::reveal(id, cx) {
            return Task::ready(());
        }
    }
    let here = |doc: Option<PathBuf>, journal: Journal, cx: &mut App| {
        let windows = windows_staying(cx);
        let home = doc
            .as_deref()
            .and_then(|d| folder_window_for(d, &windows, cx))
            .or_else(|| windows.first().cloned());
        let Some((h, ws)) = home else {
            return Some((doc, journal));
        };
        let opened = h.update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| ws.reopen(doc, journal, window, cx));
        });
        if let Err(e) = opened {
            eprintln!("markaround: could not reopen unsaved work: {e}");
        }
        None
    };
    let Some((doc, journal)) = here(doc, journal, cx) else {
        return Task::ready(());
    };
    let opening = workspace::open_window_or_report(None, vec![], cx);
    cx.spawn(async move |cx| {
        opening.await;
        // With no window its journal stays for the next launch.
        cx.update(|cx| drop(here(doc, journal, cx)));
    })
}

/// Done once the window `opening` has opened.
fn opened(opening: Task<Result<AnyWindowHandle>>, cx: &mut App) -> Task<Result<()>> {
    cx.spawn(async move |_| opening.await.map(|_| ()))
}

/// The windows a path can open in, the one used most recently first. Not
/// those that are closing: what opens there would go with them.
fn windows_staying(cx: &App) -> Vec<(AnyWindowHandle, Entity<Workspace>)> {
    let mut windows = crate::agents::windows_by_use(cx);
    windows.retain(|(_, ws)| !ws.read(cx).is_closing());
    windows
}

/// A window with no Folder and nothing but an untitled tab nobody typed in.
fn pristine_loose_window(
    windows: &[(AnyWindowHandle, Entity<Workspace>)],
    cx: &App,
) -> Option<(AnyWindowHandle, Entity<Workspace>)> {
    windows
        .iter()
        .find(|(_, ws)| {
            let ws = ws.read(cx);
            ws.folder_root().is_none() && ws.is_pristine(cx)
        })
        .cloned()
}

/// The window whose Folder most closely holds `path`, either once symlinks
/// are resolved or by name: a symlink inside a Folder belongs to it, as on
/// the command line.
fn folder_window_for(
    path: &Path,
    windows: &[(AnyWindowHandle, Entity<Workspace>)],
    cx: &App,
) -> Option<(AnyWindowHandle, Entity<Workspace>)> {
    let key = canonical_path(path);
    // The parent resolved, the name kept: where the link itself lives.
    let by_name = match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => canonical_path(dir).join(name),
        _ => key.clone(),
    };
    windows
        .iter()
        .filter_map(|(h, ws)| {
            let root = ws.read(cx).folder_root()?;
            (key.starts_with(root) || by_name.starts_with(root))
                .then(|| (root.components().count(), (*h, ws.clone())))
        })
        .max_by_key(|(depth, _)| *depth)
        .map(|(_, w)| w)
}

/// The path in a `file:` URL, as macOS sends for an opened document. Also
/// takes a plain absolute path. `None` for other URLs (another host, another
/// scheme, a bad `%` escape).
pub(crate) fn path_from_url(url: &str) -> Option<PathBuf> {
    let Some(rest) = url.strip_prefix("file://") else {
        let p = Path::new(url);
        return p.is_absolute().then(|| p.to_path_buf());
    };
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None; // a remote host
    }
    let rest = rest.split(['?', '#']).next()?;
    let bytes = percent_decode(rest)?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
    }
    #[cfg(not(unix))]
    {
        let s = String::from_utf8(bytes).ok()?;
        // file:///C:/dir/a.md names C:/dir/a.md.
        let drive = s.as_bytes().get(2) == Some(&b':');
        let s = if drive {
            s.strip_prefix('/')?
        } else {
            s.as_str()
        };
        Some(PathBuf::from(s))
    }
}

fn percent_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while let Some(&c) = b.get(i) {
        if c == b'%' {
            let hex = b.get(i + 1..i + 3)?;
            // from_str_radix alone would take a sign, as in "%+1".
            if !hex.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            i += 3;
        } else {
            out.push(c);
            i += 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{open, open_each, open_in_turn, path_from_url};
    use crate::workspace;
    use gpui_kit::TestAppContext;
    use std::fs;
    use std::path::PathBuf;

    #[test]
    fn file_urls_become_paths() {
        if cfg!(unix) {
            let p = path_from_url("file:///tmp/My%20Notes/a%23b.md").unwrap();
            assert_eq!(p, PathBuf::from("/tmp/My Notes/a#b.md"));
            let p = path_from_url("file://localhost/tmp/caf%C3%A9.md").unwrap();
            assert_eq!(p, PathBuf::from("/tmp/café.md"));
            assert_eq!(path_from_url("/tmp/a.md"), Some(PathBuf::from("/tmp/a.md")));
        }
        assert_eq!(path_from_url("file://server/share/a.md"), None);
        assert_eq!(path_from_url("file:///tmp/a%2.md"), None);
        assert_eq!(path_from_url("file:///tmp/a%zz.md"), None);
        assert_eq!(path_from_url("file:///tmp/a%+1.md"), None);
        assert_eq!(path_from_url("file:///tmp/a%-1.md"), None);
        assert_eq!(path_from_url("https://example.com/a.md"), None);
        assert_eq!(path_from_url("relative.md"), None);
    }

    fn windows(cx: &mut TestAppContext) -> Vec<Vec<String>> {
        cx.update(|cx| {
            workspace::all(cx)
                .iter()
                .map(|(_, ws)| {
                    ws.read(cx)
                        .editors()
                        .map(|e| e.read(cx).file_name())
                        .collect()
                })
                .collect()
        })
    }

    fn os_open(cx: &mut TestAppContext, paths: &[PathBuf]) {
        let paths = paths.to_vec();
        cx.update(|cx| open(paths, cx)).detach();
        cx.run_until_parked();
    }

    fn setup(cx: &mut TestAppContext) -> tempfile::TempDir {
        cx.update(gpui_kit::init);
        let d = tempfile::tempdir().unwrap();
        fs::create_dir_all(d.path().join("docs/deep")).unwrap();
        for f in ["docs/a.md", "docs/deep/b.md", "loose1.md", "loose2.md"] {
            fs::write(d.path().join(f), f).unwrap();
        }
        d
    }

    #[gpui_kit::test]
    fn loose_documents_share_a_window_and_open_once(cx: &mut TestAppContext) {
        let d = setup(cx);
        let (one, two) = (d.path().join("loose1.md"), d.path().join("loose2.md"));
        os_open(
            cx,
            &[one.clone(), two, d.path().join(".").join("loose1.md")],
        );
        assert_eq!(windows(cx), [["loose1.md", "loose2.md"]]);
        // Opened again later: shown where it is, not opened twice.
        os_open(cx, &[one]);
        assert_eq!(windows(cx), [["loose1.md", "loose2.md"]]);
    }

    /// Open another window, on nothing but an untitled tab.
    fn new_window(cx: &mut TestAppContext) {
        cx.update(|cx| workspace::open_window(None, vec![], cx))
            .detach();
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn a_loose_document_opens_in_the_window_used_last(cx: &mut TestAppContext) {
        let d = setup(cx);
        let file = |n: &str| d.path().join(n);
        fs::write(file("loose3.md"), "3").unwrap();
        // A Folder window, and a newer one without a Folder.
        os_open(cx, &[file("docs"), file("docs/a.md")]);
        new_window(cx);
        os_open(cx, &[file("loose1.md")]);
        assert_eq!(windows(cx), [["a.md"], ["loose1.md"]]);
        // The user goes back to the Folder window: it takes the next,
        // though the file is outside its Folder.
        let (folder, _) = cx.update(|cx| workspace::all(cx)[0].clone());
        cx.update(|cx| folder.update(cx, |_, window, _| window.activate_window()))
            .unwrap();
        cx.run_until_parked();
        os_open(cx, &[file("loose2.md")]);
        assert_eq!(windows(cx), [vec!["a.md", "loose2.md"], vec!["loose1.md"]]);
        // A new window is the one used last.
        new_window(cx);
        os_open(cx, &[file("loose3.md")]);
        assert_eq!(windows(cx)[2], ["loose3.md"]);
    }

    /// Close the first window, its active Document Dirty: it asks.
    fn close_dirty(cx: &mut TestAppContext) {
        let (h, ws) = cx.update(|cx| workspace::all(cx)[0].clone());
        cx.update(|cx| {
            h.update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| {
                    ws.active_editor().unwrap().clone().update(cx, |e, _| {
                        e.insert("x", true);
                    });
                    assert!(!ws.should_close(window, cx));
                })
            })
        })
        .unwrap();
    }

    /// A tab added to a window asking "Save changes?" before it closes
    /// would close with it.
    #[gpui_kit::test]
    fn a_closing_window_takes_no_file(cx: &mut TestAppContext) {
        let d = setup(cx);
        os_open(cx, &[d.path().join("loose1.md")]);
        close_dirty(cx);
        os_open(cx, &[d.path().join("loose2.md")]);
        assert_eq!(windows(cx), [["loose1.md"], ["loose2.md"]]);
    }

    /// Nor does a closing Folder window, though the file is in its Folder
    /// (found by the Neon review).
    #[gpui_kit::test]
    fn a_closing_folder_window_takes_no_file(cx: &mut TestAppContext) {
        let d = setup(cx);
        let docs = d.path().join("docs");
        os_open(cx, &[docs.clone(), docs.join("a.md")]);
        close_dirty(cx);
        os_open(cx, &[docs.join("deep/b.md")]);
        assert_eq!(windows(cx), [["a.md"], ["b.md"]]);
        // The Folder itself opens in a window that stays.
        os_open(cx, &[docs]);
        assert_eq!(windows(cx).len(), 3);
    }

    #[gpui_kit::test]
    fn a_file_in_an_open_folder_opens_as_a_tab_there(cx: &mut TestAppContext) {
        let d = setup(cx);
        os_open(cx, &[d.path().to_path_buf(), d.path().join("docs")]);
        assert_eq!(windows(cx).len(), 2);
        // The deepest Folder holding it wins; loose1.md is in the outer one.
        os_open(
            cx,
            &[d.path().join("docs/deep/b.md"), d.path().join("loose1.md")],
        );
        assert_eq!(windows(cx), [vec!["loose1.md"], vec!["b.md"]]);
        // The same Folder again just shows its window.
        os_open(cx, &[d.path().join("docs/./")]);
        assert_eq!(windows(cx).len(), 2);
    }

    #[gpui_kit::test]
    fn a_file_asked_for_while_its_folder_opens_joins_it(cx: &mut TestAppContext) {
        let d = setup(cx);
        let (docs, a) = (d.path().join("docs"), d.path().join("docs/a.md"));
        // Two sources in one turn (a Finder open, then an Open dialog's):
        // the second sees the first's window, though it opens later.
        cx.update(|cx| {
            open_in_turn(vec![docs], cx);
            open_in_turn(vec![a], cx);
        });
        cx.run_until_parked();
        assert_eq!(windows(cx), [["a.md"]]);
    }

    #[gpui_kit::test]
    fn a_file_opened_elsewhere_while_its_window_opens_leaves_no_window(cx: &mut TestAppContext) {
        let d = setup(cx);
        let (l1, l2) = (d.path().join("loose1.md"), d.path().join("loose2.md"));
        os_open(cx, &[l1]);
        // A new window starts opening for loose2.md; before it exists, a
        // drop opens loose2.md in the first window.
        cx.update(|cx| {
            let opening = workspace::open_window(None, vec![l2.clone()], cx);
            let (h, ws) = workspace::all(cx)[0].clone();
            h.update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| ws.open_path(l2, window, cx));
            })
            .unwrap();
            opening.detach();
        });
        cx.run_until_parked();
        assert_eq!(windows(cx), [["loose1.md", "loose2.md"]]);
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);
    }

    #[gpui_kit::test]
    fn nothing_to_open_takes_no_turn(cx: &mut TestAppContext) {
        setup(cx);
        assert!(cx.update(|cx| open(vec![], cx)).is_ready());
        assert!(cx.update(|cx| open_each(vec![], cx)).is_ready());
    }

    #[gpui_kit::test]
    fn a_pristine_untitled_window_gives_way(cx: &mut TestAppContext) {
        let d = setup(cx);
        cx.update(|cx| workspace::open_window(None, vec![], cx))
            .detach();
        cx.run_until_parked();
        assert_eq!(windows(cx), [["Untitled.md"]]);
        os_open(cx, &[d.path().join("loose1.md")]);
        assert_eq!(windows(cx), [["loose1.md"]]);
        // Once it has a file, the next one is a tab beside it.
        os_open(cx, &[d.path().join("loose2.md")]);
        assert_eq!(windows(cx), [["loose1.md", "loose2.md"]]);
    }

    fn folders(cx: &mut TestAppContext) -> Vec<Option<PathBuf>> {
        cx.update(|cx| {
            workspace::all(cx)
                .iter()
                .map(|(_, ws)| ws.read(cx).folder_root().map(PathBuf::from))
                .collect()
        })
    }

    #[gpui_kit::test]
    fn a_folder_sent_after_its_file_still_takes_it(cx: &mut TestAppContext) {
        let d = setup(cx);
        let docs = d.path().join("docs");
        os_open(cx, &[docs.join("a.md"), docs.clone()]);
        assert_eq!(windows(cx), [["a.md"]]);
        assert_eq!(folders(cx), [Some(docs.canonicalize().unwrap())]);
    }

    #[gpui_kit::test]
    fn a_pristine_untitled_window_takes_a_folder(cx: &mut TestAppContext) {
        let d = setup(cx);
        cx.update(|cx| workspace::open_window(None, vec![], cx))
            .detach();
        cx.run_until_parked();
        os_open(cx, &[d.path().join("docs")]);
        let docs = d.path().join("docs").canonicalize().unwrap();
        assert_eq!(folders(cx), [Some(docs)]);
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    fn a_symlink_inside_an_open_folder_opens_there(cx: &mut TestAppContext) {
        let d = setup(cx);
        let docs = d.path().join("docs");
        // The link lives in docs/, its target outside it.
        std::os::unix::fs::symlink(d.path().join("loose1.md"), docs.join("link.md")).unwrap();
        os_open(cx, std::slice::from_ref(&docs));
        os_open(cx, &[docs.join("link.md")]);
        let w = windows(cx);
        assert_eq!(w.len(), 1, "{w:?}");
        assert_eq!(w[0].len(), 1, "{w:?}");
    }
}
