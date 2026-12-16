//! The Quick Switcher and the Command Palette in a window (PRD 4.2).
//!
//! The Quick Switcher lists the Folder's every file, from an index read on
//! a background thread (`markaround_search::index`), with its candidates
//! made there too: kept between uses, and read again each time the
//! switcher opens, and on each poll of the Folder while it is up, so it
//! follows the disk without a walk per keystroke; a read that finds
//! nothing changed leaves the list alone. A poll starts no read while one
//! is in flight, nor until `WALK_BACKOFF` times the last read's duration
//! has passed, so a large Folder is not walked back to back. A read is
//! cancelled when the Folder changes, the switcher closes or the window
//! goes. Until the first
//! read is done, it lists what the Folder tree has read. A file chosen
//! after it was deleted is not opened (as a new, empty Document): a notice
//! says so, and the index is dropped. Every file is listed, as in the tree;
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
//! Folder search (`search.rs`) lists the lines of the Folder's Markdown
//! files that hold the query.
//!
//! Each closes on Escape or a click outside it, and gives the keyboard
//! back to the active Editor.

use super::*;
use crate::overlay::{Entry, Kind, Overlay, OverlayEvent, Source, Target};
use gpui_kit::component::kbd::Kbd;
use markaround_search::fuzzy::Candidate;
use markaround_search::index::{self, FolderIndex, IndexedFile};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// How many recently shown Documents get a boost.
const RECENT: usize = 8;
/// After a read of the Folder, a poll waits this many times as long as it
/// took before reading again: walking takes at most a fifth of the time.
const WALK_BACKOFF: u32 = 4;

/// The overlay that is up, and its events.
pub(super) struct Open {
    view: Entity<Overlay>,
    _events: Subscription,
}

/// The Folder's file index, kept between Quick Switcher uses. Replaced
/// whole when the Folder changes, which cancels a read in flight.
#[derive(Default)]
pub(super) struct IndexCache {
    /// The last read.
    index: Option<Arc<Prepared>>,
    /// The read in flight.
    reading: Option<Reading>,
    /// When a poll may read again (`WALK_BACKOFF`), on the executor's clock.
    next_poll: Option<std::time::Instant>,
}

/// A Folder's index with its switcher candidates, made off the UI thread.
pub(super) struct Prepared {
    root: PathBuf,
    index: FolderIndex,
    /// One per file, unboosted.
    candidates: Arc<Vec<Candidate>>,
}

impl Prepared {
    fn new(root: PathBuf, index: FolderIndex) -> Self {
        let candidates = index
            .files
            .iter()
            .map(|f| Candidate::path(&f.rel).enabled(f.opens))
            .collect();
        Self {
            root,
            index,
            candidates: Arc::new(candidates),
        }
    }

    /// The index of the file at canonical path `key`, by its `rel`, which
    /// the files are sorted by.
    fn find(&self, key: &Path) -> Option<usize> {
        let rel = rel_string(key.strip_prefix(&self.root).ok()?);
        let files = &self.index.files;
        let i = files.binary_search_by(|f| f.rel.as_str().cmp(&rel)).ok()?;
        (files[i].path == key).then_some(i)
    }
}

struct Reading {
    root: PathBuf,
    cancel: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Reading {
    /// Stop the walk too: dropping the task only drops its result.
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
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
        // Replacing Folder search stops it: its late results would land in
        // the new overlay, and its copy of the open Documents goes. A read
        // of the Folder is only for the switcher.
        self.search = Default::default();
        self.index.reading = None;
        let (source, hint) = match kind {
            Kind::Switcher => self.switcher_source(cx),
            Kind::Palette => (Source::entries(self.palette_entries(window, cx)), None),
            Kind::Search => {
                self.start_search(cx);
                let hint = super::search::initial_hint(self.folder.is_some());
                (Source::entries(vec![]), Some(hint))
            }
        };
        let view = cx.new(|cx| Overlay::new(kind, source, hint, window, cx));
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

    /// Close the overlay, if one is up, and give the keyboard back to the
    /// active Editor. Every Workspace command that changes tabs calls it
    /// first, so the overlay never stays up over another tab.
    pub(crate) fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Stops a Folder search, and a read of the Folder, in flight.
        self.search = Default::default();
        self.index.reading = None;
        if self.overlay.take().is_some() {
            match self.active_editor() {
                Some(e) => e.read(cx).focus.clone().focus(window, cx),
                None => self.focus.focus(window, cx),
            }
            cx.notify();
        }
    }

    fn on_overlay_event(&mut self, ev: OverlayEvent, window: &mut Window, cx: &mut Context<Self>) {
        let target = match ev {
            OverlayEvent::Query(q, options) => return self.search_for(q, options, cx),
            OverlayEvent::Dismiss => return self.close_overlay(window, cx),
            OverlayEvent::Choose(target) => target,
        };
        self.close_overlay(window, cx);
        match target {
            Target::Open(path) => self.open_chosen(path, None, window, cx),
            Target::OpenAt(path, spot) => self.open_chosen(path, Some(spot), window, cx),
            Target::RevealAt(id, spot) => {
                let shown = self.show_editor(id, window, cx);
                if let Some(i) = self.index_of(id).filter(|_| shown) {
                    self.tabs[i].editor.update(cx, |e, cx| {
                        e.go_to_match(&spot);
                        cx.notify();
                    });
                }
            }
            Target::Reveal(id) => {
                if !self.show_editor(id, window, cx) {
                    self.show_elsewhere(id, cx);
                }
            }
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

    /// Open a file chosen in the switcher or search, at a search match if
    /// given.
    fn open_chosen(
        &mut self,
        path: PathBuf,
        spot: Option<crate::overlay::Spot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Deleted since the index was read: opening it would make a new,
        // empty Document that saving creates again.
        if !path.is_file() || !index::is_markdown(&path) {
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            self.notice.set(crate::notice::Notice::info(format!(
                "{name} is no longer in the Folder."
            )));
            self.index.index = None;
            cx.notify();
            return;
        }
        match spot {
            Some(spot) => self.open_at(path, spot, window, cx),
            None => self.open_path(path, window, cx),
        }
    }

    // MARK: Quick Switcher

    /// What the switcher lists now, and a note about it.
    fn switcher_source(&self, cx: &Context<Self>) -> (Source, Option<SharedString>) {
        let Some(root) = self.folder_root() else {
            return (
                Source::entries(self.open_documents(cx)),
                Some(no_folder_hint().into()),
            );
        };
        match &self.index.index {
            Some(p) if p.root == root => (self.file_source(p), index_hint(&p.index)),
            // Not read yet: what the tree has, for now (only the
            // directories it shows, so few).
            _ => {
                let rows = self.folder.as_ref().map(|f| f.rows()).unwrap_or_default();
                let mut files: Vec<IndexedFile> = rows
                    .iter()
                    .filter(|r| !r.entry.is_dir)
                    .filter_map(|r| {
                        let rel = r.entry.path.strip_prefix(root).ok()?;
                        Some(IndexedFile {
                            rel: rel_string(rel),
                            path: r.entry.path.clone(),
                            opens: r.entry.opens(),
                        })
                    })
                    .collect();
                files.sort_by(|a, b| a.rel.cmp(&b.rel));
                let index = FolderIndex {
                    files,
                    truncated: false,
                };
                let p = Arc::new(Prepared::new(root.to_path_buf(), index));
                (self.file_source(&p), Some("Reading the Folder…".into()))
            }
        }
    }

    /// On each poll of the Folder, while the Quick Switcher is up: read the
    /// index again, so files made, deleted or renamed meanwhile, anywhere
    /// in the Folder (the tree polls only the directories it shows), come
    /// and go from the list. A read still in flight is left to finish, one
    /// that finds nothing changed leaves the list alone, and none starts
    /// until the last one's back-off (`WALK_BACKOFF`) is over.
    pub(super) fn refresh_switcher(&mut self, cx: &mut Context<Self>) {
        let up = self
            .overlay_view()
            .is_some_and(|o| o.read(cx).kind() == Kind::Switcher);
        let now = cx.background_executor().now();
        if up && self.index.next_poll.is_none_or(|t| now >= t) {
            self.read_index(cx);
        }
    }

    /// Read the Folder's files on a background thread, then show them in
    /// the switcher if it is still up and they changed.
    fn read_index(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.folder_root().map(Path::to_path_buf) else {
            return;
        };
        if self.index.reading.as_ref().is_some_and(|r| r.root == root) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let last = self.index.index.clone().filter(|p| p.root == root);
        let (dir, stop) = (root.clone(), cancel.clone());
        // None: cancelled. Some(None): nothing changed.
        let read = cx.background_executor().spawn(async move {
            let started = std::time::Instant::now();
            let index = index::walk(&dir, index::MAX_FILES, &stop)?;
            if last.is_some_and(|p| p.index == index) {
                return Some((None, started.elapsed()));
            }
            let fresh = Arc::new(Prepared::new(dir, index));
            Some((Some(fresh), started.elapsed()))
        });
        let task = cx.spawn(async move |this, cx| {
            let Some((fresh, took)) = read.await else {
                return;
            };
            let _ = this.update(cx, |ws, cx| {
                let now = cx.background_executor().now();
                ws.index.next_poll = Some(now + took * WALK_BACKOFF);
                ws.index_read(fresh, cx)
            });
        });
        self.index.reading = Some(Reading {
            root,
            cancel,
            _task: task,
        });
    }

    fn index_read(&mut self, fresh: Option<Arc<Prepared>>, cx: &mut Context<Self>) {
        // A read for another Folder was dropped with the cache.
        self.index.reading = None;
        let Some(fresh) = fresh else {
            return;
        };
        if self.folder_root() != Some(fresh.root.as_path()) {
            return;
        }
        self.index.index = Some(fresh.clone());
        let Some(view) = self.overlay_view() else {
            return;
        };
        if view.read(cx).kind() == Kind::Switcher {
            let source = self.file_source(&fresh);
            view.update(cx, |o, cx| {
                o.set_source(source, cx);
                o.set_hint(index_hint(&fresh.index), cx);
            });
        }
    }

    /// How much a Document ranks up for being open or recently shown, by
    /// canonical path. The one shown now gets nothing: the switcher is for
    /// going elsewhere.
    fn boosts(&self) -> HashMap<PathBuf, u32> {
        let current = self.tabs.get(self.active).and_then(|t| t.key.as_ref());
        let mut boosts: HashMap<PathBuf, u32> = self
            .recent
            .iter()
            .filter(|k| Some(*k) != current)
            .take(RECENT)
            .enumerate()
            .map(|(i, k)| (k.clone(), 40 - 4 * i as u32))
            .collect();
        for t in self.all_tabs() {
            if let Some(k) = t.key.as_ref().filter(|k| Some(*k) != current) {
                boosts.entry(k.clone()).or_insert(8);
            }
        }
        boosts
    }

    /// The switcher's list for a Folder: its candidates as read, boosted
    /// for the tabs now, and a row made only for each file shown.
    fn file_source(&self, p: &Arc<Prepared>) -> Source {
        // The index's paths are under the canonical root, so they equal the
        // tabs' keys except through a symlink (which then gets no boost).
        let boosts = self
            .boosts()
            .into_iter()
            .filter_map(|(k, b)| Some((p.find(&k)?, b)))
            .collect();
        let rows = p.clone();
        Source {
            candidates: p.candidates.clone(),
            boosts: Arc::new(boosts),
            entry: Rc::new(move |i| file_entry(&rows.index.files[i], &rows.candidates[i])),
        }
    }

    /// The Documents open in every window, for a window without a Folder.
    fn open_documents(&self, cx: &Context<Self>) -> Vec<Entry> {
        // Untitled ones too, by the name their tab shows.
        // A Document open in both panes of a window is listed once.
        let docs = |ws: &Workspace| {
            let mut seen = std::collections::HashSet::new();
            ws.all_tabs()
                .filter(|t| seen.insert(t.id))
                .map(|t| {
                    let (name, dir) = match &t.path {
                        Some(path) => (
                            path.file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                            path.parent()
                                .map(|p| p.display().to_string())
                                .unwrap_or_default(),
                        ),
                        None => (t.header.0.clone(), String::new()),
                    };
                    (t.id, name, dir, t.key.clone())
                })
                .collect::<Vec<_>>()
        };
        // This Workspace is being updated: its own tabs come from `self`.
        let me = cx.entity_id();
        let others = all(cx)
            .into_iter()
            .filter(|(_, ws)| ws.entity_id() != me)
            .flat_map(|(_, ws)| docs(ws.read(cx)));
        let boosts = self.boosts();
        docs(self)
            .into_iter()
            .chain(others)
            .map(|(id, name, dir, key)| {
                let boost = key.and_then(|k| boosts.get(&k).copied()).unwrap_or(0);
                Entry {
                    candidate: Candidate::text(&name).boosted(boost),
                    title: name.into(),
                    title_at: 0,
                    subtitle: dir.into(),
                    subtitle_at: None,
                    shortcut: None,
                    disabled_note: "",
                    group: None,
                    marks: vec![],
                    target: Target::Reveal(id),
                }
            })
            .collect()
    }

    // MARK: Command Palette

    /// The window's own commands: (name, Action, on).
    fn window_commands(&self) -> Vec<(&'static str, Box<dyn Action>, bool)> {
        let tabs = self.tabs.len();
        let split = self.is_split();
        vec![
            ("Go to File", Box::new(crate::overlay::QuickSwitcher), true),
            (
                "Search in Folder",
                Box::new(crate::overlay::SearchFolder),
                true,
            ),
            ("Find", Box::new(crate::find_bar::Find), tabs > 0),
            (
                "Find and Replace",
                Box::new(crate::find_bar::FindReplace),
                tabs > 0,
            ),
            ("Find Next", Box::new(crate::find_bar::FindNext), tabs > 0),
            (
                "Find Previous",
                Box::new(crate::find_bar::FindPrevious),
                tabs > 0,
            ),
            ("Open File…", Box::new(OpenFile), true),
            ("Open Folder…", Box::new(OpenFolder), true),
            ("New File", Box::new(NewFile), true),
            ("New Window", Box::new(super::NewWindow), true),
            (
                "Focus File Tree",
                Box::new(super::FocusFileTree),
                self.folder.is_some(),
            ),
            ("Close Tab", Box::new(CloseTab), tabs > 0),
            ("Next Tab", Box::new(NextTab), tabs > 1),
            ("Previous Tab", Box::new(PrevTab), tabs > 1),
            // Split Right, Split Down and Close Split are the View tab's.
            ("Focus Other Pane", Box::new(super::FocusOtherPane), split),
            (
                "Move Tab to Other Pane",
                Box::new(super::MoveTabToOtherPane),
                tabs > 1 || (split && tabs > 0),
            ),
            ("About MarkAround", Box::new(crate::about::About), true),
        ]
    }

    fn palette_entries(&self, window: &Window, cx: &mut Context<Self>) -> Vec<Entry> {
        let editor = self.active_editor().cloned();
        // The Ribbon catches up with a tab change only after the next
        // frame; the palette must not list the last tab's on and off.
        crate::ribbon::Ribbon::follow(&self.ribbon, editor.as_ref(), window, cx);
        self.ribbon
            .update(cx, |r, cx| r.refresh(editor.as_ref(), cx));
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
            .chain(self.ribbon.read(cx).options())
            .map(|c| (c.label, c.tab, c.action, c.enabled));
        // The Editor's commands that have no Ribbon button.
        // Undo, the clipboard and Select All (`edit.rs`): those that
        // change the text are off in a locked Document, as their keys do
        // nothing there, except that Undo and Redo work in Reading Mode
        // (an Agent Edit may land there).
        let editable = editor.as_ref().is_some_and(|e| !e.read(cx).locked());
        let has_editor = editor.is_some();
        let writable = editor
            .as_ref()
            .is_some_and(|e| e.read(cx).read_only.is_none());
        let in_code = editor
            .as_ref()
            .is_some_and(|e| e.update(cx, |e, _| e.caret_in_fenced_code()));
        let on_diagram = editor
            .as_ref()
            .is_some_and(|e| e.update(cx, |e, _| e.diagram_at(e.caret).is_some()));
        let edit = crate::edit::edit_commands()
            .into_iter()
            .map(move |(label, action)| {
                let on = match label {
                    "Copy" | "Select All" => has_editor,
                    "Copy Code Block" => in_code,
                    "Copy Diagram as PNG" | "Copy Diagram as SVG" => on_diagram,
                    "Undo" | "Redo" => writable,
                    _ => editable,
                };
                (label, "Edit", action, on)
            });
        let file: [(&'static str, &'static str, Box<dyn Action>, bool); 2] = [
            ("Save", "File", Box::new(crate::edit::Save), writable),
            ("Save As…", "File", Box::new(crate::edit::SaveAs), writable),
        ];
        let own = self
            .window_commands()
            .into_iter()
            .map(|(label, action, on)| (label, "Window", action, on));
        // Commands on the Document with no Ribbon button: on while there
        // is something for them to do.
        let remote = editor
            .as_ref()
            .is_some_and(|e| e.update(cx, |e, cx| e.remote_consented(cx)));
        let document = [(
            "Block Remote Images",
            "Document",
            Box::new(crate::images::BlockRemoteImages) as Box<dyn Action>,
            remote,
        )];
        ribbon
            .chain(file)
            .chain(edit)
            .chain(own)
            .chain(document)
            .map(|(label, tab, action, enabled)| {
                // The shortcut as the Editor (or the window) would take it.
                // None for the current View Mode, whose entry does nothing
                // (NoAction is bound to keys that unbind others).
                let shortcut = (!is_no_action(&*action))
                    .then(|| {
                        window
                            .highest_precedence_binding_for_action_in(&*action, &target)
                            .or_else(|| window.highest_precedence_binding_for_action(&*action))
                    })
                    .flatten()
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
                    group: None,
                    marks: vec![],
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

/// A file's switcher row: its name, then its directory dimmed.
fn file_entry(f: &IndexedFile, candidate: &Candidate) -> Entry {
    let (dir, name) = match f.rel.rfind('/') {
        Some(i) => f.rel.split_at(i + 1),
        None => ("", f.rel.as_str()),
    };
    Entry {
        candidate: candidate.clone(),
        title: name.to_string().into(),
        title_at: dir.chars().count(),
        subtitle: dir.trim_end_matches('/').to_string().into(),
        subtitle_at: Some(0),
        shortcut: None,
        disabled_note: "only Markdown files open",
        group: None,
        marks: vec![],
        // The path as read, not `rel`, which is lossy for a name that is
        // not UTF-8.
        target: Target::Open(f.path.clone()),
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
        "No Folder is open: these are the open Documents. Open a Folder (Cmd+Shift+O) to find its files."
    } else {
        "No Folder is open: these are the open Documents. Open a Folder (Ctrl+Shift+O) to find its files."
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
        cx.update(crate::bind_all_keys);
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
        cx.simulate_keystrokes(&format!("{M}-p"));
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
        cx.simulate_keystrokes(&format!("{M}-p"));
        type_query(&mut cx, "todo");
        cx.simulate_keystrokes("enter");
        cx.simulate_keystrokes(&format!("{M}-p"));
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

    /// Files made, deleted or renamed while the switcher is up, even in a
    /// directory the tree does not show, come and go from its list.
    #[gpui_kit::test]
    fn the_switcher_follows_the_disk_while_up(cx: &mut TestAppContext) {
        let d = folder(&["readme.md", "docs/guide.md"]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-p"));
        cx.run_until_parked();
        assert_eq!(shown(&ws, &mut cx), ["guide.md", "readme.md"]);
        fs::write(d.path().join("docs/new.md"), "").unwrap();
        fs::rename(d.path().join("readme.md"), d.path().join("intro.md")).unwrap();
        fs::remove_file(d.path().join("docs/guide.md")).unwrap();
        cx.executor().advance_clock(crate::workspace::FOLDER_POLL);
        cx.run_until_parked();
        assert_eq!(shown(&ws, &mut cx), ["new.md", "intro.md"]);
        // A query typed meanwhile stays, and filters the fresh list.
        type_query(&mut cx, "intro");
        fs::write(d.path().join("docs/intro-2.md"), "").unwrap();
        cx.executor().advance_clock(crate::workspace::FOLDER_POLL);
        cx.run_until_parked();
        let mut found = shown(&ws, &mut cx);
        found.sort();
        assert_eq!(found, ["intro-2.md", "intro.md"]);
    }

    /// A slow read of the Folder backs the polls off; closing the switcher
    /// stops a read in flight.
    #[gpui_kit::test]
    fn the_switcher_reads_a_slow_folder_less_often(cx: &mut TestAppContext) {
        let d = folder(&["readme.md"]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-p"));
        cx.run_until_parked();
        // As if the last read had taken a minute.
        let poll = crate::workspace::FOLDER_POLL;
        ws.update(&mut cx, |ws, cx| {
            let now = cx.background_executor().now();
            ws.index.next_poll = Some(now + poll * 30 * super::WALK_BACKOFF);
        });
        fs::write(d.path().join("new.md"), "").unwrap();
        cx.executor().advance_clock(poll);
        cx.run_until_parked();
        assert_eq!(shown(&ws, &mut cx), ["readme.md"], "not read again yet");
        cx.executor().advance_clock(poll * 30 * super::WALK_BACKOFF);
        cx.run_until_parked();
        assert_eq!(shown(&ws, &mut cx), ["new.md", "readme.md"]);
        // A read in flight stops when the switcher closes.
        ws.update(&mut cx, |ws, cx| {
            ws.index.next_poll = None;
            ws.refresh_switcher(cx);
            assert!(ws.index.reading.is_some());
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), None);
        ws.read_with(&cx, |ws, _| assert!(ws.index.reading.is_none()));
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
        cx.simulate_keystrokes(&format!("{M}-p"));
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
        cx.simulate_keystrokes(&format!("{M}-p"));
        cx.run_until_parked();
        assert_eq!(shown(&ws, &mut cx), ["a.md", "c.md", "-b.png"]);
        // Down to c.md; down again skips b.png and wraps to a.md; up: c.md.
        cx.simulate_keystrokes("down down up");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(tab_names(&ws, &mut cx), (vec!["c.md".into()], 0));
        // Enter on a file that does not open does nothing.
        cx.simulate_keystrokes(&format!("{M}-p"));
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
        cx.simulate_keystrokes(&format!("{M}-p"));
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
        cx.simulate_keystrokes(&format!("{M}-p"));
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        assert_eq!(open_kind(&ws, &mut cx), Some(Kind::Palette));
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        assert_eq!(open_kind(&ws, &mut cx), None);
        assert!(editor_focused(&ws, &mut cx));
        // A click outside the panel.
        cx.simulate_keystrokes(&format!("{M}-p"));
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
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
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
        cx.simulate_keystrokes(&format!("{M}-p"));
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
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        cx.run_until_parked();
        // Every command shows its shortcut, but the View Mode already
        // shown, which does nothing.
        let missing = ws.read_with(&cx, |ws, cx| {
            let o = ws.overlay_view().unwrap();
            o.read(cx)
                .shown()
                .iter()
                .filter(|e| e.shortcut.is_none())
                .map(|e| e.title.to_string())
                .collect::<Vec<_>>()
        });
        // Block Remote Images, a rare undo of a setting, and About
        // MarkAround have none either.
        // Nor do the Display Modes by name: a shortcut cycles them; nor
        // the Appearances, a setting chosen once; nor Copy Code Block,
        // whose button is on the block, or the Diagram copies, in its
        // menu; nor Insert Diagram, which opens a picker; nor New Window,
        // whose usual Cmd/Ctrl+Shift+N is Numbered List.
        assert_eq!(
            missing,
            [
                "Insert Diagram",
                "Live Preview",
                "Appearance: System",
                "Appearance: Light",
                "Appearance: Dark",
                "Compact Ribbon",
                "Classic Ribbon",
                "Collapsed Ribbon",
                "Hide Ribbon",
                "New Window",
                "About MarkAround",
                "Copy Code Block",
                "Copy Diagram as PNG",
                "Copy Diagram as SVG",
                "Block Remote Images"
            ]
        );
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
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        type_query(&mut cx, "new file");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(tab_names(&ws, &mut cx).0, ["a.md", "Untitled.md"]);
    }

    /// The core commands (`edit.rs`) are listed with their shortcuts, and
    /// choosing one runs it on the Document.
    #[gpui_kit::test]
    fn the_palette_lists_the_core_commands_with_their_shortcuts(cx: &mut TestAppContext) {
        let d = folder(&[]);
        let p = d.path().join("a.md");
        fs::write(&p, "word\n").unwrap();
        let (ws, mut cx) = window(cx, None, vec![p]);
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        cx.run_until_parked();
        let entries = ws.read_with(&cx, |ws, cx| {
            let o = ws.overlay_view().unwrap();
            o.read(cx)
                .shown()
                .iter()
                .map(|e| {
                    (
                        e.title.to_string(),
                        e.shortcut.as_ref().map(|s| s.to_string()),
                    )
                })
                .collect::<Vec<_>>()
        });
        let key = |k: &str| {
            if cfg!(target_os = "macos") {
                format!("⌘{k}")
            } else {
                format!("Ctrl+{k}")
            }
        };
        for (title, k) in [
            ("Save", key("S")),
            ("Undo", key("Z")),
            ("Cut", key("X")),
            ("Copy", key("C")),
            ("Paste", key("V")),
            ("Select All", key("A")),
        ] {
            let found = entries.iter().find(|(t, _)| t == title);
            assert_eq!(found.and_then(|f| f.1.clone()), Some(k), "{title}");
        }
        for title in ["Save As…", "Redo", "Paste as Plain Text"] {
            assert!(
                entries.iter().any(|(t, s)| t == title && s.is_some()),
                "{title}"
            );
        }
        type_query(&mut cx, "select all");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(e.read_with(&cx, |e, _| (e.anchor, e.caret)), (0, 5));
    }

    /// Block Remote Images is on only while something allows them, and
    /// blocks them again.
    #[gpui_kit::test]
    fn the_palette_blocks_remote_images_again(cx: &mut TestAppContext) {
        let d = folder(&[]);
        let p = d.path().join("a.md");
        fs::write(&p, "![far](https://example.com/far.png)\n").unwrap();
        let (ws, mut cx) = window(cx, None, vec![p]);
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        let entry = |cx: &mut VisualTestContext| {
            cx.simulate_keystrokes(&format!("{M}-shift-p"));
            type_query(cx, "block remote");
            let shown = shown(&ws, cx);
            shown[0].clone()
        };
        assert_eq!(entry(&mut cx), "-Block Remote Images", "nothing to block");
        cx.simulate_keystrokes("escape");
        // Allowed once (an answer kept on disk would reach other tests).
        e.update(&mut cx, |e, cx| e.allow_remote(None, cx));
        assert_eq!(entry(&mut cx), "Block Remote Images");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        e.update(&mut cx, |e, cx| {
            assert!(!e.remote_consented(cx));
            assert_eq!(e.status.text(), Some("Remote images are blocked again."));
        });
        assert!(editor_focused(&ws, &mut cx));
    }

    /// Choosing Link closes the palette, then opens the Link dialog: the
    /// two never stack. The palette's key does not reach past the dialog,
    /// and in Reading Mode Link is dimmed.
    #[gpui_kit::test]
    fn the_palette_gives_way_to_an_insert_dialog(cx: &mut TestAppContext) {
        let d = folder(&[]);
        let p = d.path().join("a.md");
        fs::write(&p, "word\n").unwrap();
        let (ws, mut cx) = window(cx, None, vec![p]);
        use gpui_kit::component::WindowExt as _;
        let dialog = |cx: &mut VisualTestContext| cx.update(|w, cx| w.has_active_dialog(cx));
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        type_query(&mut cx, "link");
        assert_eq!(shown(&ws, &mut cx)[0], "Link");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), None);
        assert!(dialog(&mut cx));
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), None, "no palette over the dialog");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!dialog(&mut cx));
        // Reading Mode: Link is off, and choosing it opens nothing.
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        e.update(&mut cx, |e, cx| {
            e.set_view_mode(crate::live::ViewMode::Reading);
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        type_query(&mut cx, "link");
        assert_eq!(shown(&ws, &mut cx)[0], "-Link");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(!dialog(&mut cx));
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
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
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
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        type_query(&mut cx, "insert row below");
        assert_eq!(shown(&ws, &mut cx)[0], "Insert Row Below");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(e.read_with(&cx, |e, _| e.buffer.text().lines().count()), 6);
    }

    /// The a11y tree's list-box options (label, highlighted) and the
    /// Status node's text.
    fn list_state(cx: &mut VisualTestContext) -> (Vec<(String, bool)>, String) {
        use gpui_kit::test::TestQueryExt as _;
        use gpui_kit::Role;
        cx.update(|window, _| {
            let options = window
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
            (options, status)
        })
    }

    /// Results that come in later (the Folder read again) keep the
    /// highlighted file, in the list as in the Status node, and Enter takes
    /// it: the list must not keep the row it had by its number.
    #[gpui_kit::test]
    fn later_results_keep_the_highlighted_file_everywhere(cx: &mut TestAppContext) {
        let d = folder(&["a.md", "b.md", "c.md"]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-p"));
        cx.run_until_parked();
        cx.simulate_keystrokes("down");
        cx.run_until_parked();
        assert_eq!(list_state(&mut cx).1, "b.md, 2 of 3");
        // Listed before it: its row number changes.
        fs::write(d.path().join("a2.md"), "a2").unwrap();
        ws.update(&mut cx, |ws, cx| ws.read_index(cx));
        cx.run_until_parked();
        let (options, status) = list_state(&mut cx);
        let lit: Vec<&str> = options
            .iter()
            .filter(|o| o.1)
            .map(|o| o.0.as_str())
            .collect();
        assert_eq!(lit, ["b.md"], "{options:?}");
        assert_eq!(status, "b.md, 3 of 4");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(tab_names(&ws, &mut cx).0, ["b.md"]);
    }

    /// PRD 4.2: tab and file commands dismiss the overlay before acting, so
    /// it is never left up over another tab (where its commands would go).
    #[gpui_kit::test]
    fn tab_commands_dismiss_the_overlay_first(cx: &mut TestAppContext) {
        let d = folder(&["a.md", "b.md", "c.md"]);
        let (ws, mut cx) = window(
            cx,
            Some(d.path().to_path_buf()),
            vec![d.path().join("a.md"), d.path().join("b.md")],
        );
        assert_eq!(tab_names(&ws, &mut cx).1, 1);
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-tab");
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), None);
        assert_eq!(tab_names(&ws, &mut cx).1, 0, "and the tab changed");
        assert!(editor_focused(&ws, &mut cx));
        for keys in [format!("{M}-w"), format!("{M}-n")] {
            cx.simulate_keystrokes(&format!("{M}-p"));
            cx.run_until_parked();
            cx.simulate_keystrokes(&keys);
            cx.run_until_parked();
            assert_eq!(open_kind(&ws, &mut cx), None, "{keys}");
            assert!(editor_focused(&ws, &mut cx), "{keys}");
        }
        // A file sent by the OS: dismiss, then open.
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        cx.run_until_parked();
        let c = d.path().join("c.md");
        ws.update_in(&mut cx, |ws, window, cx| ws.open_path(c, window, cx));
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), None);
        let active = ws.read_with(&cx, |ws, cx| {
            ws.active_editor().unwrap().read(cx).file_name()
        });
        assert_eq!(active, "c.md");
        assert!(editor_focused(&ws, &mut cx));
    }

    /// Escape closes the overlay with focus on the focus trap itself too.
    #[gpui_kit::test]
    fn escape_closes_it_from_the_focus_trap(cx: &mut TestAppContext) {
        let d = folder(&["a.md"]);
        let (ws, mut cx) = window(
            cx,
            Some(d.path().to_path_buf()),
            vec![d.path().join("a.md")],
        );
        cx.simulate_keystrokes(&format!("{M}-shift-p"));
        cx.run_until_parked();
        let trap = ws.read_with(&cx, |ws, cx| {
            ws.overlay_view().unwrap().read(cx).trap_focus()
        });
        cx.update(|window, cx| trap.focus(window, cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(open_kind(&ws, &mut cx), None);
        assert!(editor_focused(&ws, &mut cx));
    }

    /// A file deleted since the index was read is not opened as a new,
    /// empty Document; a notice says so and the index is read again.
    #[gpui_kit::test]
    fn a_file_deleted_since_the_index_is_not_opened(cx: &mut TestAppContext) {
        use crate::overlay::{OverlayEvent, Target};
        let d = folder(&["a.md", "b.md"]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-p"));
        cx.run_until_parked();
        assert!(ws.read_with(&cx, |ws, _| ws.index.index.is_some()));
        let b = canonical(&d.path().join("b.md"));
        fs::remove_file(&b).unwrap();
        ws.update_in(&mut cx, |ws, window, cx| {
            ws.on_overlay_event(OverlayEvent::Choose(Target::Open(b)), window, cx)
        });
        cx.run_until_parked();
        assert_eq!(tab_names(&ws, &mut cx).0.len(), 0, "no new, empty Document");
        let (notice, cached) = ws.read_with(&cx, |ws, _| {
            (
                ws.notice.text().map(str::to_owned),
                ws.index.index.is_some(),
            )
        });
        assert_eq!(notice.as_deref(), Some("b.md is no longer in the Folder."));
        assert!(!cached, "the index is dropped");
    }

    /// A file whose name is not UTF-8 opens: the switcher opens the path it
    /// read, not one rebuilt from its (lossy) display name.
    #[cfg(target_os = "linux")]
    #[gpui_kit::test]
    fn a_file_named_in_non_utf8_opens(cx: &mut TestAppContext) {
        use std::os::unix::ffi::OsStrExt as _;
        let d = folder(&[]);
        let p = d.path().join(std::ffi::OsStr::from_bytes(b"caf\xe9.md"));
        fs::write(&p, "x\n").unwrap();
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-p"));
        cx.run_until_parked();
        type_query(&mut cx, "caf");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let key = ws.read_with(&cx, |ws, _| ws.tabs.first().and_then(|t| t.key.clone()));
        assert_eq!(key, Some(canonical(&p)));
    }

    /// Highlights land on the matched chars where a grapheme is several
    /// chars: a ZWJ emoji directory, an NFD name (as macOS stores them).
    #[gpui_kit::test]
    fn highlights_land_on_the_matched_chars(cx: &mut TestAppContext) {
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        let d = folder(&[
            &format!("{family}/a.md"),
            "cafe\u{301}/readme.md",
            "notes/cafe\u{301}.md",
        ]);
        let (ws, mut cx) = window(cx, Some(d.path().to_path_buf()), vec![]);
        cx.simulate_keystrokes(&format!("{M}-p"));
        cx.run_until_parked();
        for (query, want_title, want_dir) in [
            ("a.md", vec!["a", ".", "m", "d"], vec![]),
            ("read", vec!["r", "e", "a", "d"], vec![]),
            (
                "notes cafe",
                vec!["c", "a", "f", "e"],
                vec!["n", "o", "t", "e", "s"],
            ),
        ] {
            let parts = ws.update(&mut cx, |ws, cx| {
                let o = ws.overlay_view().unwrap();
                o.update(cx, |o, cx| o.set_query_for_tests(query, cx));
                let o = o.read(cx);
                let (hit, e) = o.first().unwrap();
                (
                    crate::overlay::marked_parts(&e.title, hit, Some(e.title_at)),
                    crate::overlay::marked_parts(&e.subtitle, hit, e.subtitle_at),
                )
            });
            assert_eq!(parts.0, want_title, "{query}");
            assert_eq!(parts.1, want_dir, "{query}");
        }
    }

    /// The Folder changing mid-read drops that read: its files never
    /// show as the new Folder's, and the new Folder is read.
    #[gpui_kit::test]
    fn a_read_of_another_folder_is_dropped(cx: &mut TestAppContext) {
        let a = folder(&["from-a.md"]);
        let b = folder(&["from-b.md"]);
        let (ws, mut cx) = window(cx, Some(a.path().to_path_buf()), vec![]);
        ws.update_in(&mut cx, |ws, window, cx| {
            ws.toggle_overlay(Kind::Switcher, window, cx);
            assert!(ws.index.reading.is_some());
            ws.close_overlay(window, cx);
            ws.set_folder(b.path(), cx);
            assert!(ws.index.reading.is_none(), "cancelled");
        });
        cx.run_until_parked();
        assert!(ws.read_with(&cx, |ws, _| ws.index.index.is_none()));
        cx.simulate_keystrokes(&format!("{M}-p"));
        cx.run_until_parked();
        assert_eq!(shown(&ws, &mut cx), ["from-b.md"]);
        let root = ws.read_with(&cx, |ws, _| ws.index.index.as_ref().map(|p| p.root.clone()));
        assert_eq!(root, Some(canonical(b.path())));
    }

    /// The palette lists the active tab's on and off, even straight after a
    /// tab change, before the Ribbon has drawn it.
    #[gpui_kit::test]
    fn the_palette_follows_a_tab_change_at_once(cx: &mut TestAppContext) {
        let d = folder(&["ok.md"]);
        let ro = d.path().join("bytes.md");
        fs::write(&ro, b"\xff\xfe not UTF-8\n").unwrap();
        let (ws, mut cx) = window(cx, None, vec![ro, d.path().join("ok.md")]);
        cx.run_until_parked();
        let bold = |ws: &Entity<Workspace>, cx: &mut VisualTestContext| {
            shown(ws, cx)
                .into_iter()
                .find(|t| t.ends_with("Bold"))
                .unwrap()
        };
        ws.update_in(&mut cx, |ws, window, cx| {
            ws.activate(0, window, cx);
            ws.toggle_overlay(Kind::Palette, window, cx);
        });
        assert_eq!(bold(&ws, &mut cx), "-Bold", "read-only: off");
        ws.update_in(&mut cx, |ws, window, cx| {
            ws.activate(1, window, cx);
            ws.toggle_overlay(Kind::Palette, window, cx);
        });
        assert_eq!(bold(&ws, &mut cx), "Bold");
    }

    /// A window without a Folder lists its untitled Documents too.
    #[gpui_kit::test]
    fn untitled_documents_are_listed(cx: &mut TestAppContext) {
        let d = folder(&["a.md"]);
        let (ws, mut cx) = window(cx, None, vec![d.path().join("a.md")]);
        cx.simulate_keystrokes(&format!("{M}-n"));
        cx.simulate_keystrokes("x");
        cx.simulate_keystrokes(&format!("{M}-p"));
        cx.run_until_parked();
        assert_eq!(shown(&ws, &mut cx), ["a.md", "Untitled.md"]);
        type_query(&mut cx, "untitled");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(tab_names(&ws, &mut cx).1, 1);
    }

    /// PRD 3: with a Folder of 200,000 files already read, opening the
    /// switcher does no per-file work on the UI thread beyond one pass.
    #[gpui_kit::test]
    fn opening_the_switcher_on_a_large_folder_is_quick(cx: &mut TestAppContext) {
        use markaround_search::index::{FolderIndex, IndexedFile};
        let d = folder(&["dir0/note-0.md"]);
        let (ws, mut cx) = window(
            cx,
            Some(d.path().to_path_buf()),
            vec![d.path().join("dir0/note-0.md")],
        );
        let root = ws.read_with(&cx, |ws, _| ws.folder_root().unwrap().to_path_buf());
        let mut files: Vec<IndexedFile> = (0..200_000)
            .map(|i| {
                let rel = format!("dir{}/note-{i}.md", i % 100);
                IndexedFile {
                    path: root.join(&rel),
                    opens: i % 10 != 5,
                    rel,
                }
            })
            .collect();
        files.sort_by(|a, b| a.rel.cmp(&b.rel));
        let p = std::sync::Arc::new(super::Prepared::new(
            root,
            FolderIndex {
                files,
                truncated: false,
            },
        ));
        ws.update(&mut cx, |ws, _| ws.index.index = Some(p));
        // The new Untitled tab makes the open file a boosted one.
        cx.simulate_keystrokes(&format!("{M}-n"));
        cx.run_until_parked();
        let took = ws.update_in(&mut cx, |ws, window, cx| {
            let t = std::time::Instant::now();
            ws.toggle_overlay(Kind::Switcher, window, cx);
            t.elapsed()
        });
        // Under 1 ms when measured; debug builds can be far slower.
        let budget = if cfg!(debug_assertions) { 50 } else { 8 };
        eprintln!("opening the switcher on 200,000 files took {took:?}");
        assert!(took.as_millis() < budget, "took {took:?}");
        let first = shown(&ws, &mut cx);
        assert_eq!(first.len(), crate::overlay::MAX_ROWS);
        assert_eq!(first[0], "note-0.md", "the open file, boosted");
    }
}
