//! File > Open Recent (PRD 4.2): the files and Folders opened last, most
//! recent first, kept across launches in `recent.conf` in the state
//! directory, one `file = path` or `folder = path` line each.
//!
//! A GPUI Global, `Recents`, as the settings are. The list is noted when a
//! file or Folder opens and when a Document is saved to a new path; the
//! menu bar is rebuilt when it changes. A path that is gone is dropped
//! from the list when it is chosen. A file that cannot be written is
//! reported on stderr, and the list then lasts until the app quits.

use crate::lifecycle::canonical_path;
use crate::paths::{write_whole, Durability};
use gpui_kit::{Action, App, Global};
use std::path::{Path, PathBuf};

/// The list's file in the state directory.
const FILE: &str = "recent.conf";
/// The longest list kept, files and Folders together.
const MAX: usize = 12;

/// Open a file or Folder of the list.
#[derive(Clone, Debug, PartialEq, Eq, Action)]
#[action(namespace = markaround, no_json)]
pub(crate) struct OpenRecent {
    pub(crate) path: PathBuf,
}

/// Empty the list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Action)]
#[action(namespace = markaround, no_json)]
pub(crate) struct ClearRecent;

/// A file or Folder opened before, by its canonical path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Recent {
    pub(crate) path: PathBuf,
    pub(crate) folder: bool,
}

impl Recent {
    /// What a menu calls it: its name, and where it is.
    pub(crate) fn label(&self) -> String {
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
        let Some(own) = name(&self.path) else {
            return self.path.display().to_string();
        };
        match self.path.parent() {
            Some(dir) => format!("{own} — {}", crate::paths::tilde(dir)),
            None => own,
        }
    }
}

/// The list, and the file it is kept in (`None`: not kept).
#[derive(Default)]
pub(crate) struct Recents {
    list: Vec<Recent>,
    file: Option<PathBuf>,
}

impl Global for Recents {}

impl Recents {
    /// Read the list kept in `file`. Lines that are not its own are
    /// ignored: the file is only ever this list.
    pub(crate) fn load(file: Option<PathBuf>) -> Self {
        let text = file.as_deref().map(std::fs::read_to_string);
        let text = match text {
            Some(Ok(t)) => t,
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => {
                eprintln!("markaround: cannot read the recent files: {e}");
                String::new()
            }
            _ => String::new(),
        };
        let mut list: Vec<Recent> = text.lines().filter_map(entry).collect();
        list.truncate(MAX);
        Self { list, file }
    }

    fn save(&self) {
        let Some(file) = &self.file else { return };
        let text: String = self.list.iter().filter_map(line).collect();
        if let Err(e) = write_whole(file, text.as_bytes(), Durability::Cached) {
            eprintln!("markaround: cannot save the recent files: {e}");
        }
    }
}

fn entry(line: &str) -> Option<Recent> {
    let (kind, path) = line.split_once(" = ")?;
    let folder = match kind {
        "file" => false,
        "folder" => true,
        _ => return None,
    };
    let path = PathBuf::from(path);
    path.is_absolute().then_some(Recent { path, folder })
}

/// `r`'s line in the file. None for a path that cannot be a line of text:
/// it is on the list only until the app quits.
fn line(r: &Recent) -> Option<String> {
    let path = r.path.to_str().filter(|p| !p.contains(['\n', '\r']))?;
    let kind = if r.folder { "folder" } else { "file" };
    Some(format!("{kind} = {path}\n"))
}

/// Where the list is kept. `None` in tests, as for the settings.
pub(crate) fn file() -> Option<PathBuf> {
    (!cfg!(test)).then(|| crate::paths::state_dir().join(FILE))
}

/// The list, most recent first.
pub(crate) fn list(cx: &App) -> &[Recent] {
    cx.try_global::<Recents>().map_or(&[], |r| &r.list)
}

/// Put `path`, just opened, at the top of the list. A file that does not
/// exist yet (a new Document at a named path) waits until it is saved, and
/// MarkAround's own settings are not the user's file.
pub(crate) fn note(path: &Path, folder: bool, cx: &mut App) {
    let path = canonical_path(path);
    if !path.is_absolute() || (!folder && !path.is_file()) || crate::settings::is_own(&path, cx) {
        return;
    }
    let new = Recent { path, folder };
    let recents = cx.default_global::<Recents>();
    if recents.list.first() == Some(&new) {
        return;
    }
    recents.list.retain(|r| r.path != new.path);
    recents.list.insert(0, new);
    recents.list.truncate(MAX);
    changed(cx);
}

/// Empty the list, on disk too.
pub(crate) fn clear(cx: &mut App) {
    cx.default_global::<Recents>().list.clear();
    changed(cx);
}

/// Open `path` as the OS's open would; if it is gone, say so and drop it
/// from the list.
pub(crate) fn open(path: PathBuf, cx: &mut App) {
    if path.exists() {
        crate::workspace::open_chosen(path, cx);
        return;
    }
    cx.default_global::<Recents>()
        .list
        .retain(|r| r.path != path);
    changed(cx);
    let why = format!("{} is no longer there.", path.display());
    crate::workspace::alert_anywhere("Cannot open it", why, cx);
}

fn changed(cx: &mut App) {
    cx.default_global::<Recents>().save();
    crate::app_menu::rebuild(cx);
    // A Folder window with no tab lists them.
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::{Recent, Recents, MAX};
    use gpui_kit::TestAppContext;
    use std::path::PathBuf;

    fn names(cx: &gpui_kit::App) -> Vec<String> {
        super::list(cx)
            .iter()
            .map(|r| r.path.file_name().unwrap().to_string_lossy().into())
            .collect()
    }

    /// The list is most recent first, each path once, no longer than
    /// `MAX`, and comes back on the next launch, Folders as Folders.
    #[gpui_kit::test]
    fn the_list_is_kept_across_launches(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("state").join("recent.conf");
        cx.update(|cx| {
            cx.set_global(Recents::load(Some(file.clone())));
            for i in 0..MAX {
                let p = d.path().join(format!("{i} = é.md"));
                std::fs::write(&p, "").unwrap();
                super::note(&p, false, cx);
            }
            super::note(&d.path().join("0 = é.md"), false, cx);
            super::note(d.path(), true, cx);
            // Not there (yet): not listed.
            super::note(&d.path().join("new.md"), false, cx);
            let shown = names(cx);
            assert_eq!(shown.len(), MAX);
            assert_eq!(shown[1], "0 = é.md");
            assert_eq!(shown[2], format!("{} = é.md", MAX - 1));
            let back = Recents::load(Some(file.clone()));
            assert_eq!(back.list, super::list(cx));
            assert!(back.list[0].folder && !back.list[1].folder);
            super::clear(cx);
            assert!(Recents::load(Some(file)).list.is_empty());
        });
    }

    /// Opening files and a Folder lists them; choosing one shows it; one
    /// that is gone is dropped, and no empty Document opens in its place.
    #[gpui_kit::test]
    fn what_opens_is_listed_and_opens_again(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let paths: Vec<PathBuf> = ["a.md", "b.md"].map(|n| root.join(n)).into();
        for p in &paths {
            std::fs::write(p, "word\n").unwrap();
        }
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        cx.update(crate::app_menu::init);
        let (ws, mut vcx) = crate::test_support::open_workspace(cx, None, paths.clone());
        ws.update(&mut vcx, |ws, cx| ws.set_folder(&root, cx));
        let recent = |path: &PathBuf, folder| Recent {
            path: path.clone(),
            folder,
        };
        vcx.update(|_, cx| {
            assert_eq!(
                super::list(cx),
                [
                    recent(&root, true),
                    recent(&paths[1], false),
                    recent(&paths[0], false)
                ]
            );
        });
        let open = |vcx: &mut gpui_kit::VisualTestContext, path: &PathBuf| {
            let a = super::OpenRecent { path: path.clone() };
            vcx.update(|window, cx| window.dispatch_action(Box::new(a), cx));
            vcx.run_until_parked();
        };
        open(&mut vcx, &paths[0]);
        let shown = |vcx: &gpui_kit::VisualTestContext| {
            ws.read_with(vcx, |ws, cx| {
                let e = ws.active_editor().unwrap().read(cx);
                (e.file_name(), ws.editors().count())
            })
        };
        assert_eq!(shown(&vcx), ("a.md".to_string(), 2));
        std::fs::remove_file(&paths[1]).unwrap();
        open(&mut vcx, &paths[1]);
        assert_eq!(shown(&vcx), ("a.md".to_string(), 2));
        assert!(vcx.has_pending_prompt(), "it says the file is gone");
        vcx.update(|_, cx| assert!(!names(cx).contains(&"b.md".to_string())));
    }

    #[test]
    fn a_label_says_where_the_file_is() {
        let r = Recent {
            path: PathBuf::from("/somewhere/else/notes.md"),
            folder: false,
        };
        if cfg!(unix) {
            assert_eq!(r.label(), "notes.md — /somewhere/else");
        }
    }
}
