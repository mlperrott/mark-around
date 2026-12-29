//! A window's contents (PRD 4.2): the Ribbon, the file tree and Outline
//! beside the panes, and in each pane a strip of tabs (`tabs.rs`), each tab
//! one Document's Editor.

use crate::folder::{self, FolderTree};
use crate::lifecycle::{canonical_path, CloseEvent};
use crate::tab_order::TabSection as _;
use crate::Editor;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod outline;
mod overlays;
mod panels;
mod panes;
mod quit;
mod search;
mod tabs;
mod tree;
mod windows;

use panels::{Panel, Panels};
pub(crate) use panels::{WINDOW_MIN_H, WINDOW_MIN_W};
pub(crate) use panes::{
    CloseSplit, FocusOtherPane, MoveTabToOtherPane, SplitAxis, SplitDown, SplitRight,
};
use panes::{Pane, PaneView};
pub(crate) use quit::{init as init_quit, quit, Quit};
use windows::*;
pub(crate) use windows::{
    about_anywhere, alert_anywhere, all, new_window, open_anywhere, open_as_source, open_chosen,
    open_dropped_in_window, open_in_window, open_window, open_window_or_report, reopen, reveal,
};

actions!(
    markaround,
    [
        OpenFile,
        OpenFolder,
        NewFile,
        NewWindow,
        CloseTab,
        NextTab,
        PrevTab,
        FocusFileTree
    ]
);

/// How often an open Folder's visible directories are re-read.
const FOLDER_POLL: Duration = Duration::from_secs(2);

pub(crate) fn bind_keys(cx: &mut App) {
    crate::overlay::bind_keys(cx);
    crate::find_bar::bind_keys(cx);
    panes::bind_keys(cx);
    cx.bind_keys(key_bindings(cfg!(target_os = "macos")));
}

/// The Workspace's own bindings, with macOS's modifiers if `mac`, else
/// Windows' and Linux's: an argument, not `cfg!`, so a test sees both.
///
/// Cmd on macOS, Ctrl elsewhere. (GPUI's `secondary-` needs the OS passed
/// in, which `KeyBinding::new` doesn't do.) The OS and VS Code scheme
/// (PRD 4.2): Cmd/Ctrl+O is Open File and Cmd/Ctrl+Shift+O Open Folder;
/// Cmd/Ctrl+P is the Quick Switcher, Cmd/Ctrl+Shift+P the Command Palette
/// and Cmd/Ctrl+Shift+F Folder search. Focus File Tree is Alt+Shift+X, for
/// eXplorer (E is taken), with Alt+Shift as the table commands have it (a
/// bare Ctrl+Alt is AltGr on Windows).
pub(crate) fn key_bindings(mac: bool) -> Vec<KeyBinding> {
    let k = |m: &'static str, o: &'static str| if mac { m } else { o };
    let ctx = Some("Workspace");
    let mut keys = vec![
        KeyBinding::new(k("cmd-o", "ctrl-o"), OpenFile, ctx),
        KeyBinding::new(k("cmd-shift-o", "ctrl-shift-o"), OpenFolder, ctx),
        KeyBinding::new(k("cmd-p", "ctrl-p"), crate::overlay::QuickSwitcher, ctx),
        KeyBinding::new(
            k("cmd-shift-p", "ctrl-shift-p"),
            crate::overlay::CommandPalette,
            ctx,
        ),
        KeyBinding::new(
            k("cmd-shift-f", "ctrl-shift-f"),
            crate::overlay::SearchFolder,
            ctx,
        ),
        KeyBinding::new(k("cmd-n", "ctrl-n"), NewFile, ctx),
        KeyBinding::new(k("cmd-w", "ctrl-w"), CloseTab, ctx),
        KeyBinding::new(k("cmd-alt-shift-x", "ctrl-alt-shift-x"), FocusFileTree, ctx),
        KeyBinding::new("ctrl-tab", NextTab, ctx),
        KeyBinding::new("ctrl-shift-tab", PrevTab, ctx),
        KeyBinding::new("ctrl-pagedown", NextTab, ctx),
        KeyBinding::new("ctrl-pageup", PrevTab, ctx),
    ];
    // The Mac's own shortcuts for the next and previous tab (#146):
    // Cmd+Shift+] and [, which GPUI reports as the characters they type.
    if mac {
        keys.extend([
            KeyBinding::new("cmd-}", NextTab, ctx),
            KeyBinding::new("cmd-{", PrevTab, ctx),
        ]);
    }
    keys
}

struct Tab {
    editor: Entity<Editor>,
    id: EntityId,
    /// The Editor's view this tab shows (`views.rs`), and the element that
    /// draws it.
    view: crate::views::ViewId,
    pane: Entity<PaneView>,
    /// What the tab strip shows (name, Dirty), to redraw only on change.
    header: (String, bool),
    /// The Document's path as last seen, and its canonical form, so render
    /// and open never canonicalize.
    path: Option<PathBuf>,
    key: Option<PathBuf>,
    _subscriptions: [Subscription; 2],
}

pub(crate) struct Workspace {
    /// The focused pane's tabs and active tab (`panes.rs`).
    tabs: Vec<Tab>,
    active: usize,
    /// The focused pane's Find Bar, once opened (`find_bar.rs`).
    find: Option<Entity<crate::find_bar::FindBar>>,
    /// Where each pane's Find Bar was last drawn (first pane, then second),
    /// so a click in it is told apart from one on the pane's Document.
    find_bounds: [std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>; 2],
    /// The other pane, while the editor area is split.
    other: Option<Pane>,
    /// The focused pane is the second one: right, or bottom.
    second_focused: bool,
    split_axis: SplitAxis,
    /// The window is closing: Dirty tabs are being asked one at a time.
    closing_window: bool,
    /// The tab whose "Save changes?" (or the Save As it led to) is up.
    prompting: Option<EntityId>,
    /// The Open dialog is up.
    opening: bool,
    /// A Notice to show under the tab strip (`notice.rs`).
    pub(crate) notice: crate::notice::NoticeSlot,
    /// The focus of the Notice's ×, which outlives it (`notice::row`).
    notice_focus: FocusHandle,
    /// The Folder open in this window, if any.
    folder: Option<FolderTree>,
    /// The file the window was last said to represent (macOS shows it on
    /// Cmd-click of the title), so it is set only when it changes.
    document_path: Option<PathBuf>,
    /// Whether the window was last said to hold unsaved changes.
    edited: bool,
    /// Re-reads the Folder; dropping it stops.
    folder_poll: Option<Task<()>>,
    /// The Folder tree panel.
    tree: tree::TreePanel,
    /// Holds keyboard focus when no tab is open.
    focus: FocusHandle,
    /// A background read of never-read Folder directories is in flight.
    loading: bool,
    ribbon: Entity<crate::ribbon::Ribbon>,
    /// The Quick Switcher, Command Palette or Folder search, while it is up.
    overlay: Option<overlays::Open>,
    /// Folder search's state while it is up.
    search: search::FolderSearch,
    /// The Folder's every file, for the Quick Switcher.
    index: overlays::IndexCache,
    /// Canonical paths of the Documents last shown, most recent first.
    recent: Vec<PathBuf>,
    /// The Outline panel (`outline.rs`).
    outline: outline::OutlinePanel,
    /// How wide the tree and the Outline are (`panels.rs`).
    panels: Panels,
}

impl Workspace {
    /// A window with a tab per path. Without a Folder it always has a tab,
    /// untitled if need be; a Folder window may have none.
    pub(crate) fn new(
        folder: Option<PathBuf>,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut ws = Self {
            panels: Panels::default(),
            tabs: vec![],
            active: 0,
            find: None,
            find_bounds: Default::default(),
            other: None,
            second_focused: false,
            split_axis: SplitAxis::Right,
            closing_window: false,
            prompting: None,
            opening: false,
            notice: Default::default(),
            notice_focus: cx.focus_handle().tab_stop(true),
            folder: None,
            folder_poll: None,
            document_path: None,
            edited: false,
            tree: tree::TreePanel::new(cx),
            focus: cx.focus_handle(),
            loading: false,
            ribbon: cx.new(|_| crate::ribbon::Ribbon::new()),
            overlay: None,
            search: Default::default(),
            index: Default::default(),
            recent: vec![],
            outline: outline::OutlinePanel::new(cx),
        };
        let shown = ws.outline.shown;
        ws.ribbon.update(cx, |r, cx| r.set_outline(shown, cx));
        let me = (window.window_handle(), cx.entity().downgrade());
        let all = &mut cx.default_global::<Workspaces>().0;
        all.retain(|(_, w)| w.upgrade().is_some());
        all.push(me);
        // For the Active Document an Agent asks about.
        crate::agents::track_window(window, cx);
        // The system's Appearance, as this window sees it.
        crate::appearance::watch(window, cx);
        if let Some(f) = folder {
            ws.set_folder(&f, cx);
        }
        let asked_for_files = !paths.is_empty();
        for p in paths {
            ws.open_path(p, window, cx);
        }
        if ws.tabs.is_empty() {
            if ws.folder.is_some() {
                ws.focus.focus(window, cx);
            } else {
                ws.add_tab(None, window, cx);
                if asked_for_files {
                    // Each file opened in another window while this one
                    // was opening (a drop or a followed link there), which
                    // now shows it: this window has nothing to show.
                    // Until it goes, nothing else may open in it.
                    ws.closing_window = true;
                    window.defer(cx, |window, _| window.remove_window());
                }
            }
        }
        ws
    }

    /// Show `text` under the tabs for a while.
    pub(crate) fn inform(&mut self, text: String, cx: &mut Context<Self>) {
        self.notice.set(crate::notice::Notice::info(text));
        cx.notify();
    }

    /// Show `text` under the tabs until it is dismissed.
    pub(crate) fn tell(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.notice.set(crate::notice::Notice::error(text));
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn told(&self) -> Option<String> {
        self.notice.text().map(str::to_owned)
    }

    /// Show `dir` as this window's Folder and keep it current.
    pub(crate) fn set_folder(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let root = canonical_path(dir);
        crate::recent::note(&root, true, cx);
        self.folder = Some(FolderTree::new(root.clone()));
        // Open tabs follow the window's new Folder, for remote image
        // consent "always for this Folder"; their blocked images may now
        // load, which changes their heights.
        for t in self.all_tabs() {
            t.editor.update(cx, |e, cx| {
                e.images.folder = Some(root.clone());
                e.drop_layouts();
                cx.notify();
            });
        }
        self.sync_tree(cx);
        // Another Folder's index, or a read of it in flight, must not stay.
        self.index = Default::default();
        self.load_missing(cx);
        self.folder_poll = Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(FOLDER_POLL).await;
            let Ok(Some((g, dirs))) = this.read_with(cx, |ws, _| {
                ws.folder.as_ref().map(|f| (f.generation(), f.watched()))
            }) else {
                break;
            };
            let fresh = cx
                .background_executor()
                .spawn(async move { folder::read_dirs(dirs) })
                .await;
            let alive = this.update(cx, |ws, cx| {
                if ws.folder.as_mut().is_some_and(|f| f.apply(g, fresh)) {
                    cx.notify();
                }
                ws.load_missing(cx);
                ws.refresh_switcher(cx);
            });
            if alive.is_err() {
                break;
            }
        }));
        cx.notify();
    }

    /// Show or hide the Folder tree. A window without a Folder (a Loose
    /// Document's) has none to show. Hidden, the keyboard goes back to
    /// the Editor if the tree had it.
    pub(crate) fn toggle_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.folder.is_some() {
            if self.gave_way(Panel::Tree) {
                // It is on, but the Outline has its place: take it.
                if self.outline.focus.contains_focused(window, cx) {
                    self.focus_editor(window, cx);
                }
            } else {
                self.tree.hidden = !self.tree.hidden;
            }
            self.prefer(Panel::Tree);
            if self.tree.hidden && self.tree.focus.contains_focused(window, cx) {
                self.focus_editor(window, cx);
            }
            self.sync_tree(cx);
            cx.notify();
        }
    }

    /// Tell the Ribbon whether there is a tree, and whether it is shown.
    fn sync_tree(&self, cx: &mut Context<Self>) {
        let tree = self.folder.as_ref().map(|_| !self.tree.hidden);
        self.update_ribbon(cx, move |r, cx| r.set_tree(tree, cx));
    }

    /// Update the Ribbon once the current update is over: the Workspace's
    /// Actions may be run by the Ribbon (its buttons, KeyTips), which is
    /// being updated meanwhile.
    pub(crate) fn update_ribbon(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut crate::ribbon::Ribbon, &mut Context<crate::ribbon::Ribbon>) + 'static,
    ) {
        let ribbon = self.ribbon.downgrade();
        cx.defer(move |cx| {
            // Gone if the window closed meanwhile.
            let _ = ribbon.update(cx, f);
        });
    }

    /// Read, off the UI thread, every shown directory never read yet, until
    /// none is left (a read can reveal expanded directories inside it).
    fn load_missing(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        let Some(f) = self.folder.as_ref() else {
            return;
        };
        let missing = f.missing();
        if missing.is_empty() {
            return;
        }
        let g = f.generation();
        self.loading = true;
        let read = cx
            .background_executor()
            .spawn(async move { folder::read_dirs(missing) });
        cx.spawn(async move |this, cx| {
            let fresh = read.await;
            let _ = this.update(cx, |ws, cx| {
                ws.loading = false;
                if ws.folder.as_mut().is_some_and(|f| f.apply(g, fresh)) {
                    cx.notify();
                }
                ws.load_missing(cx);
            });
        })
        .detach();
    }

    /// A click on a tree row: expand a directory, or open a Markdown file.
    pub(crate) fn open_entry(
        &mut self,
        entry: &folder::Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if entry.is_dir {
            if let Some(f) = self.folder.as_mut() {
                f.toggle(&entry.path);
                self.load_missing(cx);
                cx.notify();
            }
        } else if entry.opens() {
            self.open_path(entry.path.clone(), window, cx);
        }
    }

    fn open_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        // Not over a dialog or a "Save changes?", nor a second panel.
        if self.opening || self.prompting.is_some() || dialog_up(window, cx) {
            return;
        }
        let Some(up) = open_panel(cx) else {
            return;
        };
        self.opening = true;
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            drop(up);
            let _ = this.update_in(cx, |ws, _, cx| {
                ws.opening = false;
                ws.notice.clear();
                match chosen {
                    Ok(Ok(Some(mut dirs))) => {
                        if let Some(dir) = dirs.pop() {
                            // One Folder per window: another opens its own.
                            if ws.folder.is_none() {
                                ws.set_folder(&dir, cx);
                            } else {
                                let opening = crate::window_queue::queued(cx, |cx| {
                                    open_window(Some(dir), vec![], cx)
                                });
                                cx.spawn(async move |this, cx| {
                                    if let Some(Err(e)) = opening.await {
                                        tell_cannot_open(&this, &e, cx);
                                    }
                                })
                                .detach();
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(e)) => ws.notice.set(crate::notice::Notice::error(format!(
                        "Cannot show the Open dialog: {e}"
                    ))),
                    Err(_) => ws.notice.set(crate::notice::Notice::error(
                        "The Open dialog closed unexpectedly.",
                    )),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Each tab's Editor, in both panes: a Document shown in both comes
    /// twice.
    pub(crate) fn editors(&self) -> impl Iterator<Item = &Entity<Editor>> {
        self.all_tabs().map(|t| &t.editor)
    }

    /// The focused pane's active tab: its Editor, and the view it shows.
    pub(crate) fn active_tab(&self) -> Option<(&Entity<Editor>, crate::views::ViewId)> {
        self.tabs.get(self.active).map(|t| (&t.editor, t.view))
    }

    /// The window's own focus, which has the keyboard with no Document
    /// (for the Ribbon's File menu tests, which macOS does not run).
    #[cfg(all(test, not(target_os = "macos")))]
    pub(crate) fn focus_for_tests(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Save the active Document (`as_new`: Save As), as its own Save
    /// would; not while an overlay, a dialog or a "Save changes?" is up.
    fn save_active(&mut self, as_new: bool, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::WindowExt as _;
        if self.overlay.is_some() || self.prompting.is_some() || window.has_active_dialog(cx) {
            return;
        }
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let view = tab.view;
        tab.editor.update(cx, |e, cx| {
            if e.make_resident(view) {
                if as_new {
                    e.save_as(false, window, cx);
                } else {
                    e.save_or_ask(window, cx);
                }
                cx.notify();
            }
        });
    }

    /// What the menu bar's View menu checks while this window is active.
    pub(crate) fn menu_state(&self, cx: &App) -> crate::app_menu::MenuState {
        let editor = self.active_editor().map(|e| e.read(cx));
        crate::app_menu::MenuState {
            mode: editor.map(|e| e.view.mode),
            focus_mode: editor.is_some_and(|e| e.view.focus_mode),
            tree: self.folder.is_some() && !self.tree.hidden && !self.gave_way(Panel::Tree),
            outline: self.outline_pressed(),
            appearance: Some(crate::appearance::AppearanceSetting::current(cx)),
        }
    }

    pub(crate) fn active_editor(&self) -> Option<&Entity<Editor>> {
        self.tabs.get(self.active).map(|t| &t.editor)
    }

    /// The Folder open in this window, as a canonical path.
    pub(crate) fn folder_root(&self) -> Option<&Path> {
        self.folder.as_ref().map(|f| f.root())
    }

    fn open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        // Not over a dialog or a "Save changes?", nor a second panel.
        if self.opening || self.prompting.is_some() || dialog_up(window, cx) {
            return;
        }
        let Some(up) = open_panel(cx) else {
            return;
        };
        self.opening = true;
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let chosen = chosen.await;
            drop(up);
            let _ = this.update_in(cx, |ws, window, cx| {
                ws.opening = false;
                ws.notice.clear();
                match chosen {
                    Ok(Ok(Some(paths))) => {
                        for p in paths {
                            ws.open_path(p, window, cx);
                        }
                    }
                    Ok(Ok(None)) => {} // cancelled
                    Ok(Err(e)) => ws.notice.set(crate::notice::Notice::error(format!(
                        "Cannot show the Open dialog: {e}"
                    ))),
                    Err(_) => ws.notice.set(crate::notice::Notice::error(
                        "The Open dialog closed unexpectedly.",
                    )),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The Find Bar of the first or the `second` pane, once opened.
    fn pane_find(&self, second: bool) -> Option<&Entity<crate::find_bar::FindBar>> {
        match &self.other {
            Some(p) if second != self.second_focused => p.find.as_ref(),
            _ => self.find.as_ref(),
        }
    }
}

/// How many recent files and Folders an empty pane offers.
const EMPTY_RECENT: usize = 5;

impl Workspace {
    /// What a pane shows with no Document open (only a Folder's window
    /// has none): the Critter and the ways to open one.
    fn empty_pane(&self, second: bool, window: &Window, cx: &App) -> Stateful<Div> {
        let empty = self.folder.as_ref().is_some_and(FolderTree::is_empty);
        let (title, hint) = if empty {
            (
                "This Folder is empty",
                "It has no files yet. Start a new Document, or open another Folder.",
            )
        } else {
            (
                "No Document is open",
                "Choose a Markdown file in the Folder, or:",
            )
        };
        let mut actions: Vec<(&'static str, Box<dyn Action>)> = vec![
            ("New File", Box::new(NewFile)),
            ("Open File…", Box::new(OpenFile)),
            ("Open Folder…", Box::new(OpenFolder)),
        ];
        if !empty {
            actions.insert(0, ("Go to File", Box::new(crate::overlay::QuickSwitcher)));
        }
        let id = if second { "empty-pane-2" } else { "empty-pane" };
        // The files and Folders opened last, but for the one shown.
        let recent = crate::recent::list(cx)
            .iter()
            .filter(|r| self.folder_root() != Some(r.path.as_path()))
            .take(EMPTY_RECENT)
            .map(|r| {
                let path = r.path.clone();
                (r.label(), crate::recent::OpenRecent { path })
            })
            .collect();
        crate::about::empty_state(id, title, hint, actions, recent, window)
    }
}

impl Workspace {
    /// The editor area of the first or the `second` pane: its active tab's
    /// view, or a hint when it has none.
    /// It is section `section` of the keyboard order (`tab_order.rs`).
    fn pane_body(
        &self,
        second: bool,
        section: isize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (tabs, active) = self.pane_tabs(second);
        let Some(t) = tabs.get(active) else {
            return div()
                .flex_1()
                .min_h(px(0.))
                .min_w(px(0.))
                .tab_section(section)
                .child(self.empty_pane(second, window, cx))
                .into_any_element();
        };
        let ribbon = self.ribbon.clone();
        let focus = t.editor.read(cx).focus_of(t.view);
        // The Pane's own remote images bar: one for the window would come
        // and go as focus moves between Panes. Outside the Editor, so its
        // buttons are in the focus order and Tab moves between them (in
        // the Editor, Tab is a tab).
        let remote = t.editor.clone().update(cx, |e, cx| {
            e.remote_banner(cx).map(|b| {
                div()
                    .flex_shrink_0()
                    .tab_section(crate::tab_order::REMOTE)
                    .child(b)
            })
        });
        let me = cx.entity().downgrade();
        // The Pane's Find Bar, across the top of its editor, before the
        // View in the keyboard order. Its bounds are kept as it is drawn.
        let bar_bounds = self.find_bounds[usize::from(second)].clone();
        bar_bounds.set(None);
        let keep = bar_bounds.clone();
        let find = self
            .pane_find(second)
            .filter(|f| f.read(cx).is_open())
            .map(|f| {
                div()
                    .relative()
                    .tab_section(crate::tab_order::FIND_BAR)
                    .child(f.clone())
                    .child(
                        canvas(move |b, _, _| keep.set(Some(b)), |_, _, _, _| {})
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full(),
                    )
            });
        div()
            .flex_1()
            .min_h(px(0.))
            .min_w(px(0.))
            .flex()
            .flex_col()
            .tab_section(section)
            // A click in a pane focuses it. A click that closes the
            // Collapsed overlay only closes it: it neither moves the caret
            // nor starts a selection, but the keyboard comes here.
            .capture_any_mouse_down(move |ev: &MouseDownEvent, window, cx| {
                if crate::ribbon::Ribbon::dismiss_overlay(&ribbon, window, cx) {
                    if let Some(f) = &focus {
                        window.focus(f, cx);
                    }
                }
                // A click in the Find Bar focuses the pane but leaves the
                // keyboard to the bar, never moving it to the Document.
                let on_bar = bar_bounds.get().is_some_and(|b| b.contains(&ev.position));
                let _ = me.update(cx, |ws, cx| {
                    if on_bar {
                        ws.focus_pane_bar(second, window, cx)
                    } else {
                        ws.focus_pane(second, window, cx)
                    }
                });
            })
            .children(remote)
            .children(find)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .tab_section(crate::tab_order::VIEW)
                    .child(t.pane.clone()),
            )
            .into_any_element()
    }

    /// Both panes, with a divider to drag between them. Each is a region
    /// named by where it is, for assistive technology.
    fn split_view(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
        let names = match self.split_axis {
            SplitAxis::Right => ["Left pane", "Right pane"],
            SplitAxis::Down => ["Top pane", "Bottom pane"],
        };
        let mut panels = vec![];
        for (second, name) in [(false, names[0]), (true, names[1])] {
            let focused = second == self.second_focused;
            let region = div()
                .id(if second { "pane-2" } else { "pane-1" })
                .role(Role::Region)
                .aria_label(name)
                .size_full()
                .min_w(px(0.))
                .min_h(px(0.))
                .flex()
                .flex_col()
                // The focused pane's tabs are underlined.
                .border_t_2()
                .border_color(if focused {
                    crate::appearance::current().accent
                } else {
                    crate::appearance::current().surface_hover
                })
                // Markdown files dropped on this pane's tabs open here.
                .on_drop::<ExternalPaths>(cx.listener(
                    move |ws, paths: &ExternalPaths, window, cx| {
                        ws.open_dropped(Some(second), paths.paths(), window, cx);
                    },
                ))
                // The pane's own section of the keyboard order: its tabs,
                // then its View.
                .child(
                    div()
                        .size_full()
                        .min_w(px(0.))
                        .min_h(px(0.))
                        .flex()
                        .flex_col()
                        .tab_section(second as isize)
                        .child(self.tab_strip(second, cx))
                        .child(self.pane_body(second, crate::tab_order::PANE_VIEW, window, cx)),
                );
            panels.push(resizable_panel().child(region));
        }
        let group = match self.split_axis {
            SplitAxis::Right => h_resizable("split-right"),
            SplitAxis::Down => v_resizable("split-down"),
        };
        div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .tab_section(crate::tab_order::PANES)
            .child(group.children(panels))
            .into_any_element()
    }

    /// Only the focused pane's view names the window.
    fn title_panes(&self, cx: &mut Context<Self>) {
        for second in [false, true] {
            let (tabs, active) = self.pane_tabs(second);
            let titled = second == self.second_focused || !self.is_split();
            if let Some(t) = tabs.get(active) {
                t.pane.update(cx, |p, cx| {
                    if p.titled != titled {
                        p.titled = titled;
                        cx.notify();
                    }
                });
            }
        }
    }
}

impl Workspace {
    /// Open the focused pane's Find Bar on its active tab (`find_bar.rs`),
    /// seeded with the selection if it is on one line; with `replace`, its
    /// replace row too.
    pub(crate) fn open_find(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() || self.prompting.is_some() {
            return;
        }
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let (editor, view) = (t.editor.clone(), t.view);
        let seed = editor.update(cx, |e, _| e.with_view(view, |e| e.selected_text()));
        let bar = self
            .find
            .get_or_insert_with(|| cx.new(|cx| crate::find_bar::FindBar::new(window, cx)))
            .clone();
        bar.update(cx, |b, cx| b.open(&editor, view, replace, seed, window, cx));
        cx.notify();
    }

    /// The focused pane's Find Bar, once opened.
    #[cfg(test)]
    pub(crate) fn find_bar(&self) -> Option<&Entity<crate::find_bar::FindBar>> {
        self.find.as_ref()
    }

    /// The Find Bar of the first or the `second` pane, and that pane's
    /// active view.
    #[cfg(test)]
    pub(crate) fn pane_for_tests(
        &self,
        second: bool,
    ) -> (
        Option<Entity<crate::find_bar::FindBar>>,
        Option<crate::views::ViewId>,
    ) {
        let (tabs, active) = self.pane_tabs(second);
        (
            self.pane_find(second).cloned(),
            tabs.get(active).map(|t| t.view),
        )
    }

    /// An overlay (Quick Switcher, Command Palette, ...) is open.
    #[cfg(test)]
    pub(crate) fn overlay_open_for_tests(&self) -> bool {
        self.overlay.is_some()
    }

    /// The second pane is the focused one.
    #[cfg(test)]
    pub(crate) fn second_focused_for_tests(&self) -> bool {
        self.second_focused
    }

    /// Every tab's view, in both panes.
    #[cfg(test)]
    pub(crate) fn all_view_ids(&self) -> Vec<crate::views::ViewId> {
        self.all_tabs().map(|t| t.view).collect()
    }

    /// Go to the next (or previous) match of the focused pane's Find Bar.
    /// With the bar closed, it opens again on its last query without
    /// taking the keyboard; with no query yet, Find opens.
    pub(crate) fn find_step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() || self.prompting.is_some() || self.tabs.is_empty() {
            return;
        }
        let Some(bar) = self.find.clone().filter(|b| b.read(cx).has_query(cx)) else {
            return self.open_find(false, window, cx);
        };
        if let Some(t) = self.tabs.get(self.active) {
            let (editor, view) = (t.editor.clone(), t.view);
            bar.update(cx, |b, cx| b.set_target(&editor, view, cx));
        }
        bar.update(cx, |b, cx| {
            if b.is_open() {
                b.step(forward, window, cx)
            } else {
                b.reopen_and_step(forward, cx)
            }
        });
        cx.notify();
    }

    /// Point each pane's Find Bar at the view its pane shows, and drop the
    /// matches from any view no open bar is searching (its pane closed, or
    /// the tab moved), so none are ever shown that nothing keeps current.
    fn sync_find(&mut self, cx: &mut Context<Self>) {
        let mut searched = vec![];
        for second in [false, true] {
            if second && !self.is_split() {
                break;
            }
            let (tabs, active) = self.pane_tabs(second);
            let Some(bar) = self.pane_find(second).cloned() else {
                continue;
            };
            let Some(t) = tabs.get(active) else {
                // The pane shows no Document: nothing to search.
                bar.update(cx, |b, cx| b.clear_target(cx));
                continue;
            };
            let (editor, view) = (t.editor.clone(), t.view);
            bar.update(cx, |b, cx| b.set_target(&editor, view, cx));
            if bar.read(cx).is_open() {
                searched.push(view);
            }
        }
        let stale: Vec<_> = self
            .all_tabs()
            .filter(|t| !searched.contains(&t.view) && t.editor.read(cx).has_find_marks(t.view))
            .map(|t| (t.editor.clone(), t.view))
            .collect();
        for (editor, view) in stale {
            editor.update(cx, |e, cx| {
                e.set_find_marks(view, None);
                cx.notify();
            });
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.tabs.is_empty() {
            // The Editor sets the title when there is one.
            let title = match &self.folder {
                Some(f) => crate::lifecycle::title(&f.name(), false),
                None => "MarkAround".into(),
            };
            crate::title_window(window, &title, cx);
        }
        self.follow_focus(window, cx);
        self.title_panes(cx);
        self.sync_find(cx);
        // The focused pane's Document; none for an Untitled one or no tab.
        // Its canonical path: AppKit needs an absolute one, and the path it
        // was opened by may be relative or hold `..`.
        let doc = self.tabs.get(self.active).and_then(|t| t.key.as_deref());
        if doc != self.document_path.as_deref() {
            window.set_document_path(doc);
            self.document_path = doc.map(Path::to_path_buf);
        }
        // The dot in the close button, on macOS: closing the window asks
        // about every Dirty tab, so any of them counts.
        let edited = self.all_tabs().any(|t| t.header.1);
        if edited != self.edited {
            window.set_window_edited(edited);
            self.edited = edited;
        }
        crate::ribbon::Ribbon::follow(&self.ribbon, self.active_editor(), window, cx);
        self.lay_out_panels(window, cx);
        if window.is_window_active() {
            let state = self.menu_state(cx);
            crate::app_menu::sync(state, cx);
        }
        let split = self.is_split();
        self.ribbon.update(cx, |r, cx| r.set_split(split, cx));
        if self.notice.get().is_none() && self.notice_focus.is_focused(window) {
            // The Notice cleared while its × had the keyboard: it goes to
            // the Document, once this frame is drawn.
            cx.defer_in(window, |ws, window, cx| ws.focus_editor(window, cx));
        }
        // An informational Notice counts down while it is drawn, and not
        // while its × has the keyboard.
        let held = self.notice_focus.is_focused(window);
        self.notice.arm(held, cx, |ws| &mut ws.notice);
        let notice = self.notice.get().map(|n| {
            let bg = match n.severity {
                crate::notice::Severity::Info => crate::appearance::current().info_bg,
                crate::notice::Severity::Error => crate::appearance::current().error_bg,
            };
            // The × goes, so the keyboard goes back to the Document.
            let me = cx.entity().downgrade();
            crate::notice::row("notice", n, &self.notice_focus, move |_, window, cx| {
                let _ = me.update(cx, |ws, cx| {
                    ws.notice.clear();
                    ws.focus_editor(window, cx);
                    cx.notify();
                });
            })
            .px_3()
            .py_1()
            .bg(bg)
            .text_size(px(12.0))
            .tab_section(crate::tab_order::NOTICE)
        });
        let outline = self.outline_panel(window, cx);
        // The editor area: one pane's tabs (each pane has its own when
        // split), the notices, then the panes.
        let main = div()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .tab_section(crate::tab_order::EDITOR_AREA)
            .when(!split, |d| d.child(self.tab_strip(false, cx)))
            .children(notice);
        let main = if split {
            main.child(self.split_view(window, cx))
        } else {
            main.child(self.pane_body(false, crate::tab_order::PANES, window, cx))
        };
        let root = div()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(crate::appearance::current().background)
            .text_color(crate::appearance::current().text)
            // A click anywhere acts on the pane keyboard focus is in,
            // even before the frame that reports a focus change.
            .capture_any_mouse_down(cx.listener(|ws, _, window, cx| ws.sync_focus(window, cx)))
            // Markdown files dropped outside the Document (the tree) open
            // as tabs; a pane (its tabs) and the canvas handle their own.
            .on_drop::<ExternalPaths>(cx.listener(|ws, paths: &ExternalPaths, window, cx| {
                ws.open_dropped(None, paths.paths(), window, cx);
            }))
            .on_action(Self::act(cx, |ws, _: &OpenFile, window, cx| {
                ws.open_dialog(window, cx)
            }))
            .on_action(Self::act(cx, |ws, _: &OpenFolder, window, cx| {
                ws.open_folder_dialog(window, cx)
            }))
            .on_action(Self::act(cx, |ws, _: &NewFile, window, cx| {
                ws.add_tab(None, window, cx)
            }))
            .on_action(|_: &crate::about::About, window, cx| crate::about::open(window, cx))
            .on_action(|_: &crate::app_menu::Minimize, window, _| window.minimize_window())
            .on_action(|_: &crate::app_menu::Zoom, window, _| window.zoom_window())
            // The Document handles these itself; from elsewhere in the
            // window (the file tree, the Outline) they act on the active
            // one, unless something modal is up.
            .on_action(Self::act(cx, |ws, _: &crate::edit::Save, window, cx| {
                ws.save_active(false, window, cx)
            }))
            .on_action(Self::act(cx, |ws, _: &crate::edit::SaveAs, window, cx| {
                ws.save_active(true, window, cx)
            }))
            .on_action(Self::act(cx, |ws, _: &CloseTab, window, cx| {
                ws.close_tab(ws.active, window, cx)
            }))
            .on_action(Self::act(cx, |ws, _: &NextTab, window, cx| {
                ws.cycle(1, window, cx)
            }))
            .on_action(Self::act(cx, |ws, _: &PrevTab, window, cx| {
                ws.cycle(-1, window, cx)
            }))
            .on_action(Self::act(cx, |ws, _: &SplitRight, window, cx| {
                ws.split(SplitAxis::Right, window, cx)
            }))
            .on_action(Self::act(cx, |ws, _: &SplitDown, window, cx| {
                ws.split(SplitAxis::Down, window, cx)
            }))
            .on_action(Self::act(cx, |ws, _: &CloseSplit, window, cx| {
                ws.close_split(window, cx)
            }))
            .on_action(Self::act(cx, |ws, _: &FocusOtherPane, window, cx| {
                ws.focus_pane(!ws.second_focused, window, cx)
            }))
            .on_action(Self::act(cx, |ws, _: &MoveTabToOtherPane, window, cx| {
                ws.move_tab_to_other_pane(window, cx)
            }))
            .on_action(Self::act(
                cx,
                |ws, _: &crate::find_bar::Find, window, cx| ws.open_find(false, window, cx),
            ))
            .on_action(Self::act(
                cx,
                |ws, _: &crate::find_bar::FindReplace, window, cx| ws.open_find(true, window, cx),
            ))
            .on_action(Self::act(
                cx,
                |ws, _: &crate::find_bar::FindNext, window, cx| ws.find_step(true, window, cx),
            ))
            .on_action(Self::act(
                cx,
                |ws, _: &crate::find_bar::FindPrevious, window, cx| ws.find_step(false, window, cx),
            ))
            .on_action(Self::act(
                cx,
                |ws, _: &crate::ribbon::ToggleFileTree, window, cx| ws.toggle_tree(window, cx),
            ))
            .on_action(Self::act(cx, |ws, _: &FocusFileTree, window, cx| {
                ws.focus_tree(window, cx)
            }))
            .on_action(Self::act(
                cx,
                |ws, _: &crate::ribbon::ToggleOutline, window, cx| ws.toggle_outline(window, cx),
            ))
            .on_action(Self::act(
                cx,
                |ws, _: &crate::overlay::QuickSwitcher, window, cx| {
                    ws.toggle_overlay(crate::overlay::Kind::Switcher, window, cx)
                },
            ))
            .on_action(Self::act(
                cx,
                |ws, _: &crate::overlay::CommandPalette, window, cx| {
                    ws.toggle_overlay(crate::overlay::Kind::Palette, window, cx)
                },
            ))
            .on_action(Self::act(
                cx,
                |ws, _: &crate::overlay::SearchFolder, window, cx| {
                    ws.toggle_overlay(crate::overlay::Kind::Search, window, cx)
                },
            ));
        let ws = cx.entity().downgrade();
        let root = crate::ribbon::on_workspace_actions(root, &self.ribbon, move |cx| {
            ws.upgrade().is_some_and(|ws| ws.read(cx).overlay.is_some())
        });
        // The Ribbon spans the window, over the file tree, the editor
        // area and the Outline.
        let body = div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .children(self.sidebar(window, cx))
            .child(main)
            .children(outline);
        crate::ribbon::watch_alt(root, &self.ribbon)
            .child(crate::ribbon::Ribbon::view(&self.ribbon, window, cx))
            .child(body)
            .children(self.overlay_view())
    }
}

#[cfg(test)]
mod tests;
