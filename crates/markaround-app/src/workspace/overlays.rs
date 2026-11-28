//! The Quick Switcher and the Command Palette in a window (PRD 4.2).
//!
//! The Quick Switcher lists the Folder's every file, from an index read on
//! a background thread (`markaround_search::index`): kept between uses,
//! and read again each time the switcher opens, so it follows the disk
//! without a walk per keystroke. Until the first read is done, it lists
//! what the Folder tree has read. Every file is listed, as in the tree;
//! those that do not open (not Markdown) are dimmed, cannot be chosen and
//! rank after the ones that can. Open and recently shown Documents rank
//! higher; the one already shown does not. Without a Folder (a Loose
//! Document's window), it lists the Documents open in every window.
//!
//! The Command Palette lists the Ribbon's commands (`Ribbon::commands`)
//! and the window's own, each with its shortcut; one the Ribbon has off
//! here is dimmed and cannot be chosen. Choosing a command dispatches its
//! Action to the active Editor, as the Ribbon button and the shortcut do.
//!
//! Either closes on Escape or a click outside it, and gives the keyboard
//! back to the active Editor.

use super::*;
use crate::overlay::{Entry, Kind, Overlay, OverlayEvent, Target};
use gpui_kit::component::kbd::Kbd;
use markaround_search::fuzzy::Candidate;
use markaround_search::index::{self, FolderIndex};
use std::sync::Arc;

/// How many recently shown Documents get a boost.
const RECENT: usize = 8;

/// The overlay that is up, and its events.
pub(super) struct Open {
    view: Entity<Overlay>,
    _events: Subscription,
}

/// The Folder's file index, kept between Quick Switcher uses.
#[derive(Default)]
pub(super) struct IndexCache {
    /// The last read, and the Folder it is of.
    index: Option<(PathBuf, Arc<FolderIndex>)>,
    /// A read is in flight.
    reading: bool,
}

impl Workspace {
    pub(super) fn overlay_view(&self) -> Option<Entity<Overlay>> {
        self.overlay.as_ref().map(|o| o.view.clone())
    }

    /// Note that the Document `key` was shown, for the switcher's ranking.
    pub(super) fn note_recent(&mut self, key: PathBuf) {
        self.recent.retain(|k| *k != key);
        self.recent.insert(0, key);
        self.recent.truncate(RECENT + 1);
    }

    /// Open the Quick Switcher or Command Palette; the same one again
    /// closes it, and the other one replaces it.
    pub(super) fn toggle_overlay(
        &mut self,
        kind: Kind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same = self
            .overlay
            .as_ref()
            .is_some_and(|o| o.view.read(cx).kind() == kind);
        if same {
            self.close_overlay(window, cx);
            return;
        }
        let (entries, hint) = match kind {
            Kind::Switcher => self.switcher_entries(cx),
            Kind::Palette => (self.palette_entries(window, cx), None),
        };
        let view = cx.new(|cx| Overlay::new(kind, entries, hint, window, cx));
        let events = cx.subscribe_in(&view, window, |ws, _, ev: &OverlayEvent, window, cx| {
            ws.on_overlay_event(ev.clone(), window, cx)
        });
        view.update(cx, |o, cx| o.focus(window, cx));
        self.overlay = Some(Open {
            view,
            _events: events,
        });
        if kind == Kind::Switcher {
            self.read_index(cx);
        }
        cx.notify();
    }

    fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.take().is_some() {
            match self.active_editor() {
                Some(e) => e.read(cx).focus.clone().focus(window, cx),
                None => self.focus.focus(window, cx),
            }
            cx.notify();
        }
    }

    fn on_overlay_event(&mut self, ev: OverlayEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        let OverlayEvent::Choose(target) = ev else {
            return;
        };
        match target {
            Target::Open(path) => self.open_path(path, window, cx),
            Target::Reveal(id) => match self.index_of(id) {
                Some(i) => self.activate(i, window, cx),
                None => {
                    self.show_elsewhere(id, cx);
                }
            },
            Target::Run(action) => {
                // To the Editor, as the Ribbon does; the window's own
                // commands reach the Workspace from there. Deferred: a
                // Workspace command can't run inside this update.
                let to = self
                    .active_editor()
                    .map_or(self.focus.clone(), |e| e.read(cx).focus.clone());
                window.defer(cx, move |window, cx| {
                    to.dispatch_action(&*action, window, cx)
                });
            }
        }
    }

    // MARK: Quick Switcher

    /// What the switcher lists now, and a note about it.
    fn switcher_entries(&self, cx: &Context<Self>) -> (Vec<Entry>, Option<SharedString>) {
        let Some(root) = self.folder_root() else {
            return (self.open_documents(cx), Some(no_folder_hint().into()));
        };
        match &self.index.index {
            Some((r, index)) if r == root => (self.file_entries(root, index), index_hint(index)),
            // Not read yet: what the tree has, for now.
            _ => {
                let rows = self.folder.as_ref().map(|f| f.rows()).unwrap_or_default();
                let files: Vec<index::IndexedFile> = rows
                    .iter()
                    .filter(|r| !r.entry.is_dir)
                    .filter_map(|r| {
                        let rel = r.entry.path.strip_prefix(root).ok()?;
                        Some(index::IndexedFile {
                            rel: rel_string(rel),
                            path: r.entry.path.clone(),
                            opens: r.entry.opens(),
                        })
                    })
                    .collect();
                let index = FolderIndex {
                    files,
                    truncated: false,
                };
                (
                    self.file_entries(root, &index),
                    Some("Reading the Folder…".into()),
                )
            }
        }
    }

    /// Read the Folder's files on a background thread, then show them in
    /// the switcher if it is still up.
    fn read_index(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.folder_root().map(Path::to_path_buf) else {
            return;
        };
        if self.index.reading {
            return;
        }
        self.index.reading = true;
        let dir = root.clone();
        let read = cx
            .background_executor()
            .spawn(async move { index::walk(&dir, index::MAX_FILES) });
        cx.spawn(async move |this, cx| {
            let fresh = Arc::new(read.await);
            let _ = this.update(cx, |ws, cx| {
                ws.index.reading = false;
                ws.index.index = Some((root.clone(), fresh.clone()));
                let Some(view) = ws.overlay_view() else {
                    return;
                };
                if view.read(cx).kind() == Kind::Switcher && ws.folder_root() == Some(&root) {
                    let entries = ws.file_entries(&root, &fresh);
                    view.update(cx, |o, cx| {
                        o.set_entries(entries, cx);
                        o.set_hint(index_hint(&fresh), cx);
                    });
                }
            });
        })
        .detach();
    }

    /// How much a Document ranks up for being open or recently shown. The
    /// one shown now gets nothing: the switcher is for going elsewhere.
    fn boosts(&self) -> Vec<(PathBuf, u32)> {
        let current = self.tabs.get(self.active).and_then(|t| t.key.as_ref());
        let mut boosts: Vec<(PathBuf, u32)> = self
            .recent
            .iter()
            .filter(|k| Some(*k) != current)
            .take(RECENT)
            .enumerate()
            .map(|(i, k)| (k.clone(), 40 - 4 * i as u32))
            .collect();
        for t in &self.tabs {
            if let Some(k) = t.key.as_ref().filter(|k| Some(*k) != current) {
                if !boosts.iter().any(|(b, _)| b == k) {
                    boosts.push((k.clone(), 8));
                }
            }
        }
        boosts
    }

    fn file_entries(&self, root: &Path, index: &FolderIndex) -> Vec<Entry> {
        // The index's paths are under the canonical root, so they equal the
        // tabs' keys except through a symlink (which then gets no boost).
        let boosts = self.boosts();
        index
            .files
            .iter()
            .map(|f| {
                let boost = boosts
                    .iter()
                    .find(|(k, _)| *k == f.path)
                    .map_or(0, |(_, b)| *b);
                let candidate = Candidate::path(&f.rel).boosted(boost).enabled(f.opens);
                let (dir, name) = match f.rel.rfind('/') {
                    Some(i) => f.rel.split_at(i + 1),
                    None => ("", f.rel.as_str()),
                };
                let title_at = dir.chars().count();
                Entry {
                    candidate,
                    title: name.to_string().into(),
                    title_at,
                    subtitle: dir.trim_end_matches('/').to_string().into(),
                    subtitle_at: Some(0),
                    shortcut: None,
                    disabled_note: "only Markdown files open",
                    target: Target::Open(root.join(&f.rel)),
                }
            })
            .collect()
    }

    /// The Documents open in every window, for a window without a Folder.
    fn open_documents(&self, cx: &Context<Self>) -> Vec<Entry> {
        let docs = |tabs: &[Tab]| {
            tabs.iter()
                .filter_map(|t| Some((t.id, t.path.clone()?, t.key.clone())))
                .collect::<Vec<_>>()
        };
        // This Workspace is being updated: its own tabs come from `self`.
        let me = cx.entity_id();
        let others = all(cx)
            .into_iter()
            .filter(|(_, ws)| ws.entity_id() != me)
            .flat_map(|(_, ws)| docs(&ws.read(cx).tabs));
        let boosts = self.boosts();
        docs(&self.tabs)
            .into_iter()
            .chain(others)
            .map(|(id, path, key)| {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let dir = path
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                let boost = boosts
                    .iter()
                    .find(|(k, _)| Some(k) == key.as_ref())
                    .map_or(0, |(_, b)| *b);
                Entry {
                    candidate: Candidate::text(&name).boosted(boost),
                    title: name.into(),
                    title_at: 0,
                    subtitle: dir.into(),
                    subtitle_at: None,
                    shortcut: None,
                    disabled_note: "",
                    target: Target::Reveal(id),
                }
            })
            .collect()
    }

    // MARK: Command Palette

    /// The window's own commands: (name, Action, on).
    fn window_commands(&self) -> Vec<(&'static str, Box<dyn Action>, bool)> {
        let tabs = self.tabs.len();
        vec![
            ("Go to File", Box::new(crate::overlay::QuickSwitcher), true),
            ("Open File…", Box::new(OpenFile), true),
            ("Open Folder…", Box::new(OpenFolder), true),
            ("New File", Box::new(NewFile), true),
            ("Close Tab", Box::new(CloseTab), tabs > 0),
            ("Next Tab", Box::new(NextTab), tabs > 1),
            ("Previous Tab", Box::new(PrevTab), tabs > 1),
        ]
    }

    fn palette_entries(&self, window: &Window, cx: &mut Context<Self>) -> Vec<Entry> {
        let editor = self.active_editor().cloned();
        let convertible = editor
            .as_ref()
            .is_some_and(|e| e.update(cx, |e, _| e.can_convert_to_table()));
        let target = editor
            .as_ref()
            .map_or(self.focus.clone(), |e| e.read(cx).focus.clone());
        let ribbon = self
            .ribbon
            .read(cx)
            .commands(convertible)
            .into_iter()
            .map(|c| (c.label, c.tab, c.action, c.enabled));
        let own = self
            .window_commands()
            .into_iter()
            .map(|(label, action, on)| (label, "Window", action, on));
        ribbon
            .chain(own)
            .map(|(label, tab, action, enabled)| {
                // The shortcut as the Editor (or the window) would take it.
                let shortcut = window
                    .highest_precedence_binding_for_action_in(&*action, &target)
                    .or_else(|| window.highest_precedence_binding_for_action(&*action))
                    .map(|b| {
                        b.keystrokes()
                            .iter()
                            .map(|k| Kbd::format(k.inner()))
                            .collect::<Vec<_>>()
                            .join(" ")
                            .into()
                    });
                Entry {
                    candidate: Candidate::text(label).enabled(enabled),
                    title: label.into(),
                    title_at: 0,
                    subtitle: tab.into(),
                    subtitle_at: None,
                    shortcut,
                    disabled_note: "not available here",
                    target: Target::Run(action),
                }
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn ribbon(&self) -> &Entity<crate::ribbon::Ribbon> {
        &self.ribbon
    }
}

fn rel_string(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn no_folder_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "No Folder is open: these are the open Documents. Open a Folder (Cmd+Alt+Shift+O) to find its files."
    } else {
        "No Folder is open: these are the open Documents. Open a Folder (Ctrl+Alt+Shift+O) to find its files."
    }
}

fn index_hint(index: &FolderIndex) -> Option<SharedString> {
    index
        .truncated
        .then(|| format!("Only the first {} files are listed.", index::MAX_FILES).into())
}

#[cfg(test)]
mod tests {
    use super::super::Workspace;
    use crate::overlay::Kind;
    use gpui_kit::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
    use std::fs;
    use std::path::{Path, PathBuf};

    const M: &str = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    /// A window as the app opens one: the Workspace inside gpui-kit's Root,
    /// with every key binding.
    fn window(
        cx: &mut TestAppContext,
        folder: Option<PathBuf>,
        paths: Vec<PathBuf>,
    ) -> (Entity<Workspace>, VisualTestContext) {
        crate::ribbon::init_for_tests(cx);
        cx.update(|cx| {
            crate::bind_editor_keys(cx);
            super::super::bind_keys(cx);
            crate::ribbon::bind_keys(cx);
        });
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let ws = cx.new(|cx| Workspace::new(folder, paths, window, cx));
            *keep.borrow_mut() = Some(ws.clone());
            gpui_kit::base::Root::new(ws, window, cx)
        });
        let ws = slot.borrow().clone().unwrap();
        let vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
        (ws, vcx)
    }

    fn folder(files: &[&str]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for f in files {
            let p = d.path().join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, format!("# {f}\n")).unwrap();
        }
        d
    }

    fn open_kind(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Kind> {
        ws.read_with(cx, |ws, cx| ws.overlay_view().map(|o| o.read(cx).kind()))
    }

    /// The listed titles, best first, with `-` before those that can't be
    /// chosen.
    fn shown(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
        ws.read_with(cx, |ws, cx| {
            let o = ws.overlay_view().expect("an overlay is up");
            let o = o.read(cx);
            o.shown()
                .iter()
                .map(|e| {
                    let off = if e.candidate.enabled { "" } else { "-" };
                    format!("{off}{}", e.title)
                })
                .collect()
        })
    }

    fn type_query(cx: &mut VisualTestContext, text: &str) {
        cx.simulate_input(text);
        cx.run_until_parked();
    }

    fn tab_names(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> (Vec<String>, usize) {
        ws.read_with(cx, |ws, cx| {
            (
                ws.editors().map(|e| e.read(cx).file_name()).collect(),
                ws.active,
            )
        })
    }

    /// Whether the keyboard is in the active Editor.
    fn editor_focused(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
        let e = ws
            .read_with(cx, |ws, _| ws.active_editor().cloned())
            .unwrap();
        cx.update(|window, cx| e.read(cx).focus.is_focused(window))
    }

    fn canonical(p: &Path) -> PathBuf {
        crate::lifecycle::canonical_path(p)
    }

    #[gpui_kit::test]
    fn the_switcher_opens_a_file_or_shows_its_tab(cx: &mut TestAppContext) {
        let d = folder(&["docs/guide.md", "notes/todo.md", "readme.md", "logo.png"]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-o"));
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), Some(Kind::Switcher));
        // Every file, as in the tree; the one that doesn't open is last.
        assert_eq!(
            shown(&ws, &mut cx),
            ["guide.md", "todo.md", "readme.md", "-logo.png"]
        );
        type_query(&mut cx, "gui");
        assert_eq!(shown(&ws, &mut cx), ["guide.md"]);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), None);
        assert_eq!(tab_names(&ws, &mut cx), (vec!["guide.md".into()], 0));
        assert!(editor_focused(&ws, &mut cx));
        // Another file, then back to the first: its tab, not a second one.
        cx.simulate_keystrokes(&format!("{M}-o"));
        type_query(&mut cx, "todo");
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes(&format!("{M}-o"));
        cx.run_until_parked();
        // Recently shown files come first; the one shown now does not.
        assert_eq!(shown(&ws, &mut cx)[0], "guide.md");
        type_query(&mut cx, "guide");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(
            tab_names(&ws, &mut cx),
            (vec!["guide.md".into(), "todo.md".into()], 0)
        );
        assert!(editor_focused(&ws, &mut cx));
    }

    /// PRD 4.7: a screen reader meets a named dialog holding list-box
    /// options (gpui-kit's list box itself is not observable in tests),
    /// sees which option is active, and hears it through the Status node as
    /// the arrows move it.
    #[gpui_kit::test]
    fn screen_readers_see_a_dialog_a_list_and_the_active_entry(cx: &mut TestAppContext) {
        use gpui_kit::test::TestQueryExt as _;
        use gpui_kit::Role;
        let d = folder(&["a.md", "b.md", "c.png"]);
        let (_ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-o"));
        cx.run_until_parked();
        let tree = |cx: &mut VisualTestContext| {
            cx.update(|window, _| {
                let dialog = window
                    .find_all_by_role(Role::Dialog)
                    .iter()
                    .any(|d| d.label() == Some("Quick Switcher"));
                let options: Vec<(String, bool)> = window
                    .find_all_by_role(Role::ListBoxOption)
                    .iter()
                    .map(|o| {
                        let label = o.label().unwrap_or_default().to_string();
                        (label, o.selected() == Some(true))
                    })
                    .collect();
                let status = window
                    .find_all_by_role(Role::Status)
                    .iter()
                    .filter_map(|s| s.label().map(str::to_string))
                    .collect::<Vec<_>>()
                    .join(" | ");
                (dialog, options, status)
            })
        };
        let (dialog, options, status) = tree(&mut cx);
        assert!(dialog, "a dialog named for what it is");
        assert_eq!(
            options,
            [
                ("a.md".to_string(), true),
                ("b.md".to_string(), false),
                ("c.png, only Markdown files open".to_string(), false),
            ]
        );
        assert_eq!(status, "a.md, 1 of 3");
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        let (_, options, status) = tree(&mut cx);
        assert!(options[1].1, "b.md is active: {options:?}");
        assert_eq!(status, "b.md, 2 of 3");
    }

    #[gpui_kit::test]
    fn arrows_move_the_highlight_past_files_that_do_not_open(cx: &mut TestAppContext) {
        let d = folder(&["a.md", "b.png", "c.md"]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-o"));
        cx.run_until_parked();
        assert_eq!(shown(&ws, &mut cx), ["a.md", "c.md", "-b.png"]);
        // Down to c.md; down again skips b.png and wraps to a.md; up: c.md.
        cx.simulate_keystrokes("down down up");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(tab_names(&ws, &mut cx), (vec!["c.md".into()], 0));
        // Enter on a file that does not open does nothing.
        cx.simulate_keystrokes(&format!("{M}-o"));
        type_query(&mut cx, "png");
        assert_eq!(shown(&ws, &mut cx), ["-b.png"]);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), Some(Kind::Switcher));
        assert_eq!(tab_names(&ws, &mut cx).0.len(), 1);
    }

    #[gpui_kit::test]
    fn escape_a_click_outside_or_the_shortcut_again_closes_it(cx: &mut TestAppContext) {
        let d = folder(&["a.md", "b.md"]);
        let (ws, mut cx) = window(
            cx,
            Some(d.path().to_path_buf()),
            vec![d.path().join("a.md")],
        );
        assert!(editor_focused(&ws, &mut cx));
        // Escape closes at once, even with a query typed.
        cx.simulate_keystrokes(&format!("{M}-o"));
        type_query(&mut cx, "b");
        assert!(!editor_focused(&ws, &mut cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), None);
        assert!(
            editor_focused(&ws, &mut cx),
            "the keyboard is back in the Editor"
        );
        // The same shortcut closes it; the other one swaps it.
        cx.simulate_keystrokes(&format!("{M}-o"));
        cx.simulate_keystrokes(&format!("{M}-p"));
        assert_eq!(open_kind(&ws, &mut cx), Some(Kind::Palette));
        cx.simulate_keystrokes(&format!("{M}-p"));
        assert_eq!(open_kind(&ws, &mut cx), None);
        assert!(editor_focused(&ws, &mut cx));
        // A click outside the panel.
        cx.simulate_keystrokes(&format!("{M}-o"));
        cx.run_until_parked();
        cx.simulate_click(
            gpui_kit::point(gpui_kit::px(4.), gpui_kit::px(400.)),
            Modifiers::none(),
        );
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), None);
        assert!(editor_focused(&ws, &mut cx));
    }

    #[gpui_kit::test]
    fn tab_keeps_the_keyboard_in_the_overlay(cx: &mut TestAppContext) {
        let d = folder(&["a.md"]);
        let (ws, mut cx) = window(
            cx,
            Some(d.path().to_path_buf()),
            vec![d.path().join("a.md")],
        );
        cx.simulate_keystrokes(&format!("{M}-p"));
        cx.run_until_parked();
        let view = ws.read_with(&cx, |ws, _| ws.overlay_view().unwrap());
        for key in ["tab", "tab", "shift-tab"] {
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert!(!editor_focused(&ws, &mut cx), "{key}");
            assert_eq!(open_kind(&ws, &mut cx), Some(Kind::Palette));
        }
        // Still typing into the query.
        type_query(&mut cx, "bold");
        assert_eq!(shown(&ws, &mut cx)[0], "Bold");
        drop(view);
    }

    #[gpui_kit::test]
    fn without_a_folder_it_lists_the_open_documents(cx: &mut TestAppContext) {
        let d = folder(&["a.md", "b.md", "c.md"]);
        let paths: Vec<PathBuf> = ["a.md", "b.md", "c.md"].map(|f| d.path().join(f)).into();
        let (ws, mut cx) = window(cx, None, paths);
        assert_eq!(tab_names(&ws, &mut cx).1, 2);
        cx.simulate_keystrokes(&format!("{M}-o"));
        cx.run_until_parked();
        // The most recently shown other Document first.
        assert_eq!(shown(&ws, &mut cx), ["b.md", "a.md", "c.md"]);
        let hint = ws.read_with(&cx, |ws, cx| {
            ws.overlay_view()
                .unwrap()
                .read(cx)
                .hint()
                .map(|h| h.to_string())
        });
        assert!(hint.unwrap().starts_with("No Folder is open"));
        type_query(&mut cx, "a");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(tab_names(&ws, &mut cx).1, 0);
        assert!(editor_focused(&ws, &mut cx));
        let key = ws.read_with(&cx, |ws, _| ws.tabs[0].key.clone());
        assert_eq!(key, Some(canonical(&d.path().join("a.md"))));
    }

    #[gpui_kit::test]
    fn the_palette_runs_the_ribbon_action_on_the_editor(cx: &mut TestAppContext) {
        let d = folder(&[]);
        let p = d.path().join("a.md");
        fs::write(&p, "word\n").unwrap();
        let (ws, mut cx) = window(cx, None, vec![p]);
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        e.update(&mut cx, |e, _| e.move_to(2, false, false));
        cx.simulate_keystrokes(&format!("{M}-p"));
        cx.run_until_parked();
        // Every command shows its shortcut.
        let missing = ws.read_with(&cx, |ws, cx| {
            let o = ws.overlay_view().unwrap();
            o.read(cx)
                .shown()
                .iter()
                .filter(|e| e.shortcut.is_none())
                .map(|e| e.title.to_string())
                .collect::<Vec<_>>()
        });
        assert!(missing.is_empty(), "no shortcut: {missing:?}");
        type_query(&mut cx, "bold");
        let first = ws.read_with(&cx, |ws, cx| {
            let o = ws.overlay_view().unwrap();
            let o = o.read(cx);
            let e = o.shown()[0];
            (
                e.title.to_string(),
                e.shortcut.as_ref().map(|s| s.to_string()),
            )
        });
        let ctrl_b = if cfg!(target_os = "macos") {
            "⌘B"
        } else {
            "Ctrl+B"
        };
        assert_eq!(first, ("Bold".into(), Some(ctrl_b.into())));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), None);
        assert_eq!(e.read_with(&cx, |e, _| e.buffer.text()), "**word**\n");
        assert!(editor_focused(&ws, &mut cx));
        // The window's own commands too.
        cx.simulate_keystrokes(&format!("{M}-p"));
        type_query(&mut cx, "new file");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(tab_names(&ws, &mut cx).0, ["a.md", "Untitled.md"]);
    }

    #[gpui_kit::test]
    fn commands_the_ribbon_has_off_cannot_be_chosen(cx: &mut TestAppContext) {
        let d = folder(&[]);
        let p = d.path().join("a.md");
        let doc = "para\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        fs::write(&p, doc).unwrap();
        let (ws, mut cx) = window(cx, None, vec![p]);
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        e.update(&mut cx, |e, _| e.move_to(2, false, false));
        cx.run_until_parked();
        cx.simulate_keystrokes(&format!("{M}-p"));
        type_query(&mut cx, "insert row below");
        assert_eq!(shown(&ws, &mut cx)[0], "-Insert Row Below");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(e.read_with(&cx, |e, _| e.buffer.text()), doc);
        cx.simulate_keystrokes("escape");
        // In the table it is on, and runs there.
        let in_table = doc.find("1 |").unwrap() + 1;
        e.update(&mut cx, |e, cx| {
            e.move_to(in_table, false, false);
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes(&format!("{M}-p"));
        type_query(&mut cx, "insert row below");
        assert_eq!(shown(&ws, &mut cx)[0], "Insert Row Below");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(e.read_with(&cx, |e, _| e.buffer.text().lines().count()), 6);
    }
}
