//! Files the OS hands us (PRD 4.2 "OS file open"): command-line paths, and
//! on macOS the open-document events Finder sends to a running app.
//!
//! A file inside a Folder already open in a window opens as a tab there (the
//! deepest such Folder wins). Any other file is a Loose Document in its own
//! window, unless a window holds nothing but an untitled tab nobody typed
//! in, which it replaces. A file already open anywhere is shown where it is:
//! one Editor per file, app-wide.
//!
//! Each process keeps that rule for itself. A second launch on Linux or
//! Windows is a second process; forwarding it to the first is not done yet.

use crate::lifecycle::{canonical_path, editor_for};
use crate::workspace::{self, Workspace};
use gpui_kit::*;
use std::path::{Path, PathBuf};

/// The app's id for the desktop: the Linux `.desktop` file's name and the
/// Wayland/X11 app id, which is how desktops find its icon and file types.
pub(crate) const APP_ID: &str = "markaround";

/// Open each path as the OS asked. Failures are reported on stderr: there
/// may be no window yet to show them in.
pub(crate) fn open(paths: Vec<PathBuf>, cx: &mut App) {
    for p in paths {
        if let Err(e) = open_one(p.clone(), cx) {
            eprintln!("markaround: could not open {}: {e}", p.display());
        }
    }
}

fn open_one(path: PathBuf, cx: &mut App) -> Result<()> {
    let windows = workspace::all(cx);
    if path.is_dir() {
        let root = canonical_path(&path);
        let open = windows
            .iter()
            .find(|(_, ws)| ws.read(cx).folder_root() == Some(root.as_path()));
        return match open {
            Some((h, _)) => h.update(cx, |_, window, _| window.activate_window()),
            None => workspace::open_window(Some(path), vec![], cx),
        };
    }
    if let Some(id) = editor_for(&path, cx) {
        if workspace::reveal(id, cx) {
            return Ok(());
        }
    }
    let key = canonical_path(&path);
    let home = folder_window_for(&key, &windows, cx).or_else(|| {
        windows
            .iter()
            .find(|(_, ws)| {
                let ws = ws.read(cx);
                ws.folder_root().is_none() && ws.is_pristine(cx)
            })
            .cloned()
    });
    match home {
        Some((h, ws)) => h.update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| ws.open_path(path, window, cx));
            window.activate_window();
        }),
        None => workspace::open_window(None, vec![path], cx),
    }
}

/// The window whose Folder most closely holds `key` (a canonical path).
fn folder_window_for(
    key: &Path,
    windows: &[(AnyWindowHandle, Entity<Workspace>)],
    cx: &App,
) -> Option<(AnyWindowHandle, Entity<Workspace>)> {
    windows
        .iter()
        .filter_map(|(h, ws)| {
            let root = ws.read(cx).folder_root()?;
            key.starts_with(root)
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
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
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
    use super::{open, path_from_url};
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
        cx.update(|cx| open(paths, cx));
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
    fn loose_documents_get_a_window_each_and_open_once(cx: &mut TestAppContext) {
        let d = setup(cx);
        let (one, two) = (d.path().join("loose1.md"), d.path().join("loose2.md"));
        os_open(
            cx,
            &[one.clone(), two, d.path().join(".").join("loose1.md")],
        );
        assert_eq!(windows(cx), [["loose1.md"], ["loose2.md"]]);
        // Opened again later: shown where it is, not opened twice.
        os_open(cx, &[one]);
        assert_eq!(windows(cx).len(), 2);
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
    fn a_pristine_untitled_window_gives_way(cx: &mut TestAppContext) {
        let d = setup(cx);
        cx.update(|cx| workspace::open_window(None, vec![], cx).unwrap());
        assert_eq!(windows(cx), [["Untitled.md"]]);
        os_open(cx, &[d.path().join("loose1.md")]);
        assert_eq!(windows(cx), [["loose1.md"]]);
        // A Loose Document window with a file is not reused.
        os_open(cx, &[d.path().join("loose2.md")]);
        assert_eq!(windows(cx), [["loose1.md"], ["loose2.md"]]);
    }
}
