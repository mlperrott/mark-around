//! A window's tabs (PRD 4.2): each tab is one Document's Editor.
//!
//! Closing a tab asks its Editor (`request_close`), which answers with a
//! `CloseEvent`. Closing the window asks each Dirty tab in turn and stops at
//! the first one the user keeps; closing the last tab closes the window.
//! Only one tab asks at a time: other close requests wait for its answer.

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
mod panes;
mod quit;
mod search;
mod tree;

pub(crate) use panes::{
    CloseSplit, FocusOtherPane, MoveTabToOtherPane, SplitAxis, SplitDown, SplitRight,
};
use panes::{Pane, PaneView};
pub(crate) use quit::{init as init_quit, quit, Quit};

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
    vec![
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
    ]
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

/// Every window's Workspace, so a file open in one window is shown there
/// rather than opened twice, and Quit can close each.
#[derive(Default)]
struct Workspaces(Vec<(AnyWindowHandle, WeakEntity<Workspace>)>);

impl Global for Workspaces {}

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
}

/// Every live window's Workspace.
pub(crate) fn all(cx: &App) -> Vec<(AnyWindowHandle, Entity<Workspace>)> {
    cx.try_global::<Workspaces>().map_or(vec![], |all| {
        all.0
            .iter()
            .filter_map(|(h, ws)| Some((*h, ws.upgrade()?)))
            .collect()
    })
}

/// Bring forward the window and tab holding Editor `id`. False if no
/// window has it. Call it outside any Workspace update.
pub(crate) fn reveal(id: EntityId, cx: &mut App) -> bool {
    let Some((handle, ws)) = all(cx)
        .into_iter()
        .find(|(_, ws)| ws.read(cx).has_editor(id))
    else {
        return false;
    };
    handle
        .update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| ws.show_editor(id, window, cx));
            window.activate_window();
        })
        .is_ok()
}

/// Open a window on a Folder and/or files. A window closes only once its
/// Dirty tabs agree. The window opens on a later turn of the foreground:
/// the task says which one, or why it could not. Dropping the task before
/// then cancels the window.
pub(crate) fn open_window(
    folder: Option<PathBuf>,
    paths: Vec<PathBuf>,
    cx: &mut App,
) -> Task<Result<AnyWindowHandle>> {
    let options = WindowOptions {
        // Matches the .desktop file, so Linux desktops find the icon and
        // file associations (packaging/linux).
        app_id: Some(crate::os_open::APP_ID.into()),
        icon: crate::icon::window_icon(),
        ..WindowOptions::default()
    };
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        let ws = cx.new(|cx| Workspace::new(folder, paths, window, cx));
        let weak = ws.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |ws, cx| ws.should_close(window, cx))
                .unwrap_or(true)
        });
        ws
    });
    cx.spawn(async move |_| Ok(opening.await?.0))
}

/// Open a window as [`open_window`] does, and report on stderr if it
/// cannot open: there may be no window to say so in. Done once it has
/// opened or failed.
pub(crate) fn open_window_or_report(
    folder: Option<PathBuf>,
    paths: Vec<PathBuf>,
    cx: &mut App,
) -> Task<()> {
    let opening = open_window(folder, paths, cx);
    cx.spawn(async move |_| {
        if let Err(e) = opening.await {
            eprintln!("markaround: could not open a window: {e}");
        }
    })
}

/// Tell the user a window could not open: in `ws`'s window, or on stderr
/// once that window has closed. True if the window showed it.
fn tell_cannot_open(
    ws: &WeakEntity<Workspace>,
    e: &impl std::fmt::Display,
    cx: &mut AsyncApp,
) -> bool {
    let shown = ws.update(cx, |ws, cx| {
        ws.notice.set(crate::notice::Notice::error(format!(
            "Cannot open a window: {e}"
        )));
        cx.notify();
    });
    if shown.is_err() {
        eprintln!("markaround: could not open a window: {e}");
    }
    shown.is_ok()
}

/// The active window, else any window: where an app-wide command shows
/// itself. None while no window is open.
fn some_window(cx: &App) -> Option<AnyWindowHandle> {
    cx.active_window().or_else(|| cx.windows().first().copied())
}

/// Run `then` in the active window, else any window, else a new untitled
/// one once it has opened. In its turn in the window queue, so a window
/// still opening is found, not opened twice.
fn in_some_window(cx: &mut App, then: impl FnOnce(AnyWindowHandle, &mut App) + 'static) {
    crate::window_queue::queued(cx, move |cx| {
        if let Some(handle) = some_window(cx) {
            then(handle, cx);
            return Task::ready(());
        }
        let opening = open_window(None, vec![], cx);
        cx.spawn(async move |cx| match opening.await {
            Ok(handle) => cx.update(|cx| then(handle, cx)),
            Err(e) => eprintln!("markaround: could not open a window: {e}"),
        })
    })
    .detach();
}

/// The Dock icon clicked: an untitled window if none is open, once any
/// window still opening has.
pub(crate) fn reopen(cx: &mut App) {
    crate::window_queue::queued(cx, |cx| {
        if cx.windows().is_empty() {
            return open_window_or_report(None, vec![], cx);
        }
        Task::ready(())
    })
    .detach();
}

/// About MarkAround when no Workspace took it (the app menu with no window
/// open, or none active): in the active window, else any window, else a
/// new untitled one.
pub(crate) fn about_anywhere(cx: &mut App) {
    in_some_window(cx, |handle, cx| {
        let _ = handle.update(cx, |_, window, cx| {
            window.activate_window();
            crate::about::open(window, cx);
        });
    });
}

/// Tell the user `title` and `detail` in a native alert, over the active
/// window, or a new one when none is open (macOS app menu commands).
pub(crate) fn alert_anywhere(title: &str, detail: String, cx: &mut App) {
    let title = title.to_string();
    in_some_window(cx, move |handle, cx| {
        let _ = handle.update(cx, |_, window, cx| {
            window.activate_window();
            // The answer is only OK: nothing waits on it.
            drop(window.prompt(PromptLevel::Info, &title, Some(&detail), &["OK"], cx));
        });
    });
}

/// New Window, or New File with no window open: a new window on an
/// untitled Document.
pub(crate) fn new_window(cx: &mut App) {
    crate::window_queue::queued(cx, |cx| open_window_or_report(None, vec![], cx)).detach();
}

/// Open File (`folder` false) or Open Folder when no Workspace took it:
/// with no window open (macOS keeps running), or from the menu bar over a
/// window whose dialog has the keyboard. Ask, then open what was chosen as
/// the OS's open would; not while a window has a dialog or a "Save
/// changes?" up, which the Open panel would cover, nor while an Open panel
/// is already up.
pub(crate) fn open_anywhere(folder: bool, cx: &mut App) {
    // The Action runs inside the active window's update, where that
    // window cannot be read: look once the update is over.
    cx.defer(move |cx| {
        if busy_anywhere(cx) {
            return;
        }
        let Some(up) = open_panel(cx) else {
            return;
        };
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: !folder,
            prompt: None,
        });
        cx.spawn(async move |cx| {
            let chosen = chosen.await;
            drop(up);
            match chosen {
                Ok(Ok(Some(paths))) => cx.update(|cx| crate::os_open::open_in_turn(paths, cx)),
                Ok(Ok(None)) => {} // cancelled
                Ok(Err(e)) => eprintln!("markaround: cannot show the Open dialog: {e}"),
                Err(_) => eprintln!("markaround: the Open dialog closed unexpectedly"),
            }
        })
        .detach();
    });
}

/// Some window has a dialog up, or is asking "Save changes?" (or the Save
/// As it led to). Call it outside any window's update.
fn busy_anywhere(cx: &mut App) -> bool {
    all(cx)
        .iter()
        .any(|(_, ws)| ws.read(cx).prompting.is_some())
        || cx.windows().into_iter().any(|h| {
            h.update(cx, |_, window, cx| dialog_up(window, cx))
                .unwrap_or(false)
        })
}

/// `window` shows a dialog (a window without the dialog layer has none).
fn dialog_up(window: &mut Window, cx: &mut App) -> bool {
    use gpui_kit::component::WindowExt as _;
    window.root::<gpui_kit::base::Root>().flatten().is_some() && window.has_active_dialog(cx)
}

/// Whether an Open panel is up, app-wide. GPUI's panel is not modal, so a
/// second Open (another window's, or the menu bar's) would stack a second
/// panel over the first.
#[derive(Default)]
struct OpenPanel(std::rc::Rc<std::cell::Cell<bool>>);

impl Global for OpenPanel {}

/// Held while an Open panel is up: dropping it, once the panel answers or
/// its task is dropped, lets the next one open.
struct OpenPanelUp(std::rc::Rc<std::cell::Cell<bool>>);

impl Drop for OpenPanelUp {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// Claim the app's one Open panel; None while one is already up.
fn open_panel(cx: &mut App) -> Option<OpenPanelUp> {
    let up = cx.default_global::<OpenPanel>().0.clone();
    if up.replace(true) {
        return None;
    }
    Some(OpenPanelUp(up))
}

/// Open `path` as a tab in the Workspace of window `handle` (a followed
/// link). Call it outside any update of that window.
pub(crate) fn open_in_window(handle: AnyWindowHandle, path: PathBuf, cx: &mut App) {
    update_in_window(handle, cx, |ws, window, cx| ws.open_path(path, window, cx));
}

/// Open Markdown files `paths`, dropped on view `on.1` of Editor `on.0`,
/// as tabs in the pane showing that view (`attach.rs`). Call it outside
/// any update of window `handle`.
pub(crate) fn open_dropped_in_window(
    handle: AnyWindowHandle,
    on: (EntityId, crate::views::ViewId),
    paths: Vec<PathBuf>,
    cx: &mut App,
) {
    update_in_window(handle, cx, |ws, window, cx| {
        ws.focus_pane_of(on, window, cx);
        for p in paths {
            ws.open_path(p, window, cx);
        }
    });
}

fn update_in_window(
    handle: AnyWindowHandle,
    cx: &mut App,
    f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>),
) {
    let ws = cx.try_global::<Workspaces>().and_then(|all| {
        all.0
            .iter()
            .find(|(h, _)| *h == handle)
            .and_then(|(_, ws)| ws.upgrade())
    });
    if let Some(ws) = ws {
        let _ = handle.update(cx, |_, window, cx| {
            ws.update(cx, |ws, cx| f(ws, window, cx));
        });
    }
}

fn header(e: &Editor) -> (String, bool) {
    (e.file_name(), e.buffer.is_dirty())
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

    /// Show `dir` as this window's Folder and keep it current.
    pub(crate) fn set_folder(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let root = canonical_path(dir);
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
            self.tree.hidden = !self.tree.hidden;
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
            mode: editor.map(|e| e.live.mode),
            focus_mode: editor.is_some_and(|e| e.focus_mode),
            tree: self.folder.is_some() && !self.tree.hidden,
            outline: self.outline.shown,
            appearance: Some(crate::appearance::AppearanceSetting::current(cx)),
        }
    }

    pub(crate) fn active_editor(&self) -> Option<&Entity<Editor>> {
        self.tabs.get(self.active).map(|t| &t.editor)
    }

    /// Open `path` in a tab, or switch to the tab that already has it.
    pub(crate) fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        let key = canonical_path(&path);
        if let Some(i) = self.tabs.iter().position(|t| t.key.as_ref() == Some(&key)) {
            self.activate(i, window, cx);
            return;
        }
        // Open in the other pane: a view of it opens in this one too.
        let there = self.other.as_ref().and_then(|p| {
            p.tabs
                .iter()
                .find(|t| t.key.as_ref() == Some(&key))
                .map(|t| t.editor.clone())
        });
        if let Some(editor) = there {
            self.add_view_tab(editor, window, cx);
            return;
        }
        // Open in another window: show it there. A second Editor would share
        // the file and its recovery journal.
        if let Some(id) = crate::lifecycle::editor_for(&path, cx) {
            if self.show_elsewhere(id, cx) {
                return;
            }
        }
        // A lone untitled tab nobody typed in gives way to the opened file.
        if self.is_pristine(cx) {
            self.tabs.clear();
        }
        self.add_tab(Some(path), window, cx);
    }

    /// Nothing here but one untitled tab nobody typed in: a file opened
    /// into this window replaces it.
    /// Not while an Open dialog is up: its answer is still coming here.
    pub(crate) fn is_pristine(&self, cx: &App) -> bool {
        !self.opening && !self.is_split() && self.tabs.len() == 1 && {
            let e = self.tabs[0].editor.read(cx);
            e.path.is_none()
                && e.buffer.len_bytes() == 0
                && !e.buffer.is_dirty()
                && !e.saving_as
                && !e.closing
                && e.images_pending == 0
        }
    }

    /// The Folder open in this window, as a canonical path.
    pub(crate) fn folder_root(&self) -> Option<&Path> {
        self.folder.as_ref().map(|f| f.root())
    }

    /// Bring forward the window and tab holding Editor `id`, if another
    /// window has it.
    fn show_elsewhere(&self, id: EntityId, cx: &mut Context<Self>) -> bool {
        let me = cx.entity_id();
        if !all(cx)
            .iter()
            .any(|(_, ws)| ws.entity_id() != me && ws.read(cx).has_editor(id))
        {
            return false;
        }
        // Another window can't be updated from inside this one's update.
        cx.defer(move |cx| {
            reveal(id, cx);
        });
        true
    }

    fn add_tab(&mut self, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.folder_root().map(Path::to_path_buf);
        let editor = cx.new(|cx| {
            let mut e = Editor::open(path, cx.focus_handle());
            // For remote image consent "always for this Folder".
            e.images.folder = folder;
            e.watch(window, cx);
            e
        });
        let view = editor.read(cx).view_id();
        let tab = self.new_tab(editor, view, window, cx);
        self.tabs.push(tab);
        self.activate(self.tabs.len() - 1, window, cx);
    }

    /// Open another view of `editor`, whose Document the other pane shows,
    /// as a tab in the focused pane.
    fn add_view_tab(
        &mut self,
        editor: Entity<Editor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = editor.update(cx, |e, cx| e.add_view(window, cx));
        let tab = self.new_tab(editor, view, window, cx);
        self.tabs.push(tab);
        self.activate(self.tabs.len() - 1, window, cx);
    }

    /// A tab showing `view` of `editor`.
    fn new_tab(
        &mut self,
        editor: Entity<Editor>,
        view: crate::views::ViewId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let closed = cx.subscribe_in(&editor, window, |ws, editor, ev, window, cx| {
            ws.on_close_event(editor, *ev, window, cx)
        });
        // Redraw the tab strip only when a tab's name or Dirty state changes,
        // not on every keystroke or scroll.
        let changed = cx.observe(&editor, |ws, editor, cx| {
            let e = editor.read(cx);
            let new = header(e);
            let path = e.path.clone();
            let other = ws.other.iter_mut().flat_map(|p| p.tabs.iter_mut());
            for t in ws.tabs.iter_mut().chain(other) {
                if t.editor != editor {
                    continue;
                }
                if t.path != path {
                    // Save As: a new file, maybe with the same name.
                    t.key = path.as_deref().map(canonical_path);
                    t.path = path.clone();
                    cx.notify();
                }
                if t.header != new {
                    t.header = new.clone();
                    cx.notify();
                }
            }
        });
        let e = editor.read(cx);
        let (id, head, path) = (editor.entity_id(), header(e), e.path.clone());
        let key = path.as_deref().map(canonical_path);
        let pane = cx.new(|cx| PaneView::new(editor.clone(), view, cx));
        Tab {
            editor,
            id,
            view,
            pane,
            header: head,
            path,
            key,
            _subscriptions: [closed, changed],
        }
    }

    fn activate(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        let Some(tab) = self.tabs.get(i) else {
            return;
        };
        self.active = i;
        // The tab's view becomes the one keys and the Ribbon act on.
        let view = tab.view;
        let focus = tab.editor.update(cx, |e, cx| {
            if e.view_id() != view {
                e.make_resident(view);
                // The Ribbon follows the view's caret and focus.
                cx.notify();
            }
            e.focus.clone()
        });
        focus.focus(window, cx);
        if let Some(key) = tab.key.clone() {
            self.note_recent(key);
        }
        cx.notify();
    }

    fn cycle(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        if n > 0 {
            let i = (self.active as isize + by).rem_euclid(n) as usize;
            self.activate(i, window, cx);
        }
    }

    fn index_of(&self, id: EntityId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub(crate) fn close_tab(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.get(i).map(|t| t.id) {
            self.close_tab_id(id, window, cx);
        }
    }

    /// Close a tab of the focused pane by its Editor's id, so a click meant
    /// for one tab can never close another that has moved into its place.
    /// If the other pane shows the Document too, only this view of it
    /// closes, without asking. Ignored while another tab is asking "Save
    /// changes?".
    fn close_tab_id(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        if self.prompting.is_some() {
            return;
        }
        let Some(i) = self.index_of(id) else {
            return;
        };
        let t = &self.tabs[i];
        let (editor, view) = (t.editor.clone(), t.view);
        if editor.update(cx, |e, _| e.view_count() > 1 && e.remove_view(view)) {
            self.tabs.remove(i);
            self.after_tab_removed(i, window, cx);
            return;
        }
        self.close_document(id, window, cx);
    }

    /// A tab's close button in the first or `second` pane was clicked:
    /// focus that pane and close the tab. Ignored while a tab is asking
    /// "Save changes?", so the panes stay as they are until it is answered.
    fn close_from_strip(
        &mut self,
        second: bool,
        id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prompting.is_some() {
            return;
        }
        self.focus_pane(second, window, cx);
        self.close_tab_id(id, window, cx);
    }

    /// Close Editor `id`'s Document, asking first if it is Dirty; every
    /// tab showing it goes once it closes. Ignored while another tab is
    /// asking "Save changes?".
    fn close_document(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompting.is_some() || !self.has_editor(id) {
            return;
        }
        if self.index_of(id).is_none() {
            self.focus_pane(!self.second_focused, window, cx);
        }
        let Some(i) = self.index_of(id) else {
            return;
        };
        let editor = self.tabs[i].editor.clone();
        // Show a Dirty tab before asking about it; a clean one just goes.
        if editor.read(cx).buffer.is_dirty() {
            self.prompting = Some(id);
            self.activate(i, window, cx);
        }
        editor.update(cx, |e, cx| e.request_close(window, cx));
    }

    fn on_close_event(
        &mut self,
        editor: &Entity<Editor>,
        ev: CloseEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = editor.entity_id();
        let was_asking = self.prompting == Some(id);
        if was_asking {
            self.prompting = None;
        }
        match ev {
            CloseEvent::Kept => {
                if was_asking {
                    if self.closing_window {
                        quit::cancel(cx);
                    }
                    self.closing_window = false;
                }
            }
            CloseEvent::Closed => {
                // Its tab in the other pane goes too.
                if let Some(p) = self.other.as_mut() {
                    if let Some(j) = p.tabs.iter().position(|t| t.id == id) {
                        p.tabs.remove(j);
                        if p.active > j {
                            p.active -= 1;
                        }
                        p.active = p.active.min(p.tabs.len().saturating_sub(1));
                    }
                }
                match self.index_of(id) {
                    Some(i) => {
                        self.tabs.remove(i);
                        self.after_tab_removed(i, window, cx);
                    }
                    // Its only tab was in the other pane (the panes were
                    // swapped while it asked).
                    None => {
                        self.drop_empty_pane();
                        cx.notify();
                    }
                }
                if self.closing_window && was_asking && !self.tabs.is_empty() {
                    self.close_next_dirty(window, cx);
                }
            }
        }
    }

    /// Tab `i` of the focused pane was removed: show its neighbour, or close
    /// the pane if it was the last, or the window if nothing is left.
    fn after_tab_removed(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        // An emptied pane closes; if it was the focused one, the other
        // takes its place.
        let emptied = self.tabs.is_empty();
        self.drop_empty_pane();
        if self.tabs.is_empty() {
            // A Folder window stays open on its tree.
            if self.folder.is_some() && !self.closing_window {
                self.active = 0;
                self.focus.focus(window, cx);
                cx.notify();
            } else {
                window.remove_window();
            }
            return;
        }
        let next = if emptied {
            self.active
        } else if self.active > i {
            self.active - 1
        } else {
            self.active.min(self.tabs.len() - 1)
        };
        self.activate(next, window, cx);
    }

    /// The window wants to close. With Dirty tabs, ask each in turn and close
    /// the window once none are left; until then it stays open.
    pub(crate) fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.is_dirty(cx) {
            return true;
        }
        if self.prompting.is_some() {
            // A tab is already asking: carry on to the others once it's
            // answered, unless the user keeps it.
            self.closing_window = true;
        } else if !self.closing_window {
            self.closing_window = true;
            self.close_next_dirty(window, cx);
        }
        false
    }

    /// The window is closing, perhaps once its Dirty tabs have been asked.
    pub(crate) fn is_closing(&self) -> bool {
        self.closing_window
    }

    /// Whether any tab is Dirty.
    fn is_dirty(&self, cx: &App) -> bool {
        self.all_tabs().any(|t| t.editor.read(cx).buffer.is_dirty())
    }

    fn close_next_dirty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty = self
            .all_tabs()
            .find(|t| t.editor.read(cx).buffer.is_dirty())
            .map(|t| t.id);
        match dirty {
            Some(id) => self.close_document(id, window, cx),
            None => window.remove_window(),
        }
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

    /// The tabs of the first or the `second` pane.
    fn pane_tabs(&self, second: bool) -> (&[Tab], usize) {
        match &self.other {
            Some(p) if second != self.second_focused => (&p.tabs, p.active),
            _ => (&self.tabs, self.active),
        }
    }

    /// The Find Bar of the first or the `second` pane, once opened.
    fn pane_find(&self, second: bool) -> Option<&Entity<crate::find_bar::FindBar>> {
        match &self.other {
            Some(p) if second != self.second_focused => p.find.as_ref(),
            _ => self.find.as_ref(),
        }
    }

    /// The tab strip of the first or the `second` pane. A click on a tab
    /// of the other pane focuses that pane too.
    fn tab_strip(&self, second: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let (tabs, current) = self.pane_tabs(second);
        let tabs = tabs.iter().enumerate().map(|(i, t)| {
            let (name, dirty) = t.header.clone();
            let active = i == current;
            let id = t.id;
            let key = id.as_u64() as usize;
            // Assistive technology's Click lands on an element's centre,
            // which on a short tab name is the close button: each gets its
            // own handler instead (found by the Neon review).
            let (me, me2) = (cx.entity().downgrade(), cx.entity().downgrade());
            div()
                .id(("tab", key))
                .debug_selector({
                    let name = name.clone();
                    move || format!("tab-{name}")
                })
                .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                    let _ = me.update(cx, |ws, cx| {
                        ws.focus_pane(second, window, cx);
                        if let Some(i) = ws.index_of(id) {
                            ws.activate(i, window, cx)
                        }
                    });
                })
                .role(Role::Tab)
                .aria_selected(active)
                .aria_label(if dirty {
                    format!("{name} (modified)")
                } else {
                    name.to_string()
                })
                .flex()
                .items_center()
                .gap_1()
                .px_3()
                .py_1()
                .border_r_1()
                .border_color(crate::appearance::current().border)
                .bg(if active {
                    crate::appearance::current().background
                } else {
                    crate::appearance::current().surface_hover
                })
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .cursor_pointer()
                .on_click(cx.listener(move |ws, _, window, cx| {
                    ws.focus_pane(second, window, cx);
                    if let Some(i) = ws.index_of(id) {
                        ws.activate(i, window, cx)
                    }
                }))
                // A middle click closes the tab, as its × does.
                .on_aux_click(cx.listener(move |ws, ev: &ClickEvent, window, cx| {
                    if ev.is_middle_click() {
                        ws.close_from_strip(second, id, window, cx)
                    }
                }))
                .child(name.clone())
                .child(
                    div()
                        .id(("close", key))
                        .role(Role::Button)
                        .aria_label(format!("Close {name}"))
                        .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                            let _ = me2
                                .update(cx, |ws, cx| ws.close_from_strip(second, id, window, cx));
                        })
                        .w(px(14.))
                        .text_color(crate::appearance::current().muted)
                        .cursor_pointer()
                        // The Dirty dot sits where the close button is, as
                        // in most editors; both close the tab.
                        .child(if dirty { "●" } else { "×" })
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            cx.stop_propagation();
                            ws.close_from_strip(second, id, window, cx)
                        })),
                )
        });
        // After the tabs: a new Untitled Document in this pane, as New
        // File (Cmd/Ctrl+N) does in the focused one.
        let new_tab = {
            use gpui_kit::component::button::{Button, ButtonVariants as _};
            use gpui_kit::component::Sizable as _;
            Button::new(if second { "new-tab-2" } else { "new-tab" })
                .ghost()
                .xsmall()
                .icon(gpui_kit::component::Icon::new(assets::IconName::Plus))
                .accessibility_label("New Tab")
                .tooltip_with_action("New Tab", &NewFile, Some("Workspace"))
                .on_click(cx.listener(move |ws, _, window, cx| {
                    ws.focus_pane(second, window, cx);
                    ws.add_tab(None, window, cx);
                }))
        };
        div()
            .id(if second { "tabs-2" } else { "tabs" })
            .role(Role::TabList)
            .aria_label("Open Documents")
            .flex()
            .items_center()
            .overflow_x_scroll()
            .bg(crate::appearance::current().surface_hover)
            .text_size(px(12.0))
            .border_b_1()
            .border_color(crate::appearance::current().border)
            .children(tabs)
            .child(div().px_1().flex_shrink_0().child(new_tab))
    }
}

impl Workspace {
    /// What a pane shows with no Document open (only a Folder's window
    /// has none): the Critter and the ways to open one.
    fn empty_pane(&self, second: bool, window: &Window) -> Stateful<Div> {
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
        crate::about::empty_state(id, title, hint, actions, window)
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
                .child(self.empty_pane(second, window))
                .into_any_element();
        };
        let ribbon = self.ribbon.clone();
        let focus = t.editor.read(cx).focus_of(t.view);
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
                Some(f) => format!("{} — MarkAround", f.name()),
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
        crate::ribbon::Ribbon::follow(&self.ribbon, self.active_editor(), window, cx);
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
        // Outside the Editor, so its buttons are in the focus order
        // and Tab moves between them (in the Editor, Tab is a tab).
        let remote = self.active_editor().cloned().and_then(|e| {
            e.update(cx, |e, cx| {
                e.remote_banner(cx).map(|b| {
                    div()
                        .tab_section(crate::tab_order::REMOTE)
                        .child(b)
                        .into_any_element()
                })
            })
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
            .children(notice)
            .children(remote);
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
mod tests {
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

    pub(super) fn workspace(
        cx: &mut TestAppContext,
        paths: Vec<PathBuf>,
    ) -> WindowHandle<Workspace> {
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
        use gpui_kit::{AppContext as _, Entity, VisualTestContext};
        let (d, _) = files(&[("a.md", "a")]);
        // Opened by a path with `..` (a followed link): the window still
        // represents the file by its absolute, canonical path (Neon).
        fs::create_dir(d.path().join("sub")).unwrap();
        let p = vec![d.path().join("sub").join("..").join("a.md")];
        crate::ribbon::init_for_tests(cx);
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let dir = d.path().to_path_buf();
        let w = cx.add_window(move |window, cx| {
            let ws = cx.new(|cx| Workspace::new(Some(dir), p, window, cx));
            *keep.borrow_mut() = Some(ws.clone());
            gpui_kit::base::Root::new(ws, window, cx)
        });
        let ws: Entity<Workspace> = slot.borrow().clone().unwrap();
        let mut cx = VisualTestContext::from_window(w.into(), cx);
        cx.run_until_parked();
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        let file = fs::canonicalize(d.path().join("a.md")).unwrap();
        assert_eq!(cx.window_title().as_deref(), Some("a.md — MarkAround"));
        assert_eq!(cx.document_path(), Some(file));
        assert_eq!(e.update(&mut cx, |e, _| e.status_path()), "a.md");
        e.update(&mut cx, |e, cx| {
            e.insert("x", true);
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(cx.window_title().as_deref(), Some("a.md • — MarkAround"));
        // The title is set only when it changes: on macOS each set moves
        // the traffic lights (Neon).
        cx.update(|window, cx| {
            assert!(!crate::title_window(window, "a.md • — MarkAround", cx));
            assert!(crate::title_window(window, "b.md — MarkAround", cx));
            assert!(crate::title_window(window, "a.md • — MarkAround", cx));
        });
        // An Untitled Document represents no file.
        cx.update(|window, cx| ws.update(cx, |ws, cx| ws.add_tab(None, window, cx)));
        cx.run_until_parked();
        assert_eq!(
            cx.window_title().as_deref(),
            Some("Untitled.md — MarkAround")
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
        use gpui_kit::{AppContext as _, Modifiers, VisualTestContext};
        let (_d, p) = files(&[("a.md", "para\n")]);
        crate::ribbon::init_for_tests(cx);
        crate::ribbon::bind_keys_for_tests(cx);
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let ws = cx.new(|cx| Workspace::new(None, p, window, cx));
            *keep.borrow_mut() = Some(ws.clone());
            gpui_kit::base::Root::new(ws, window, cx)
        });
        let ws = slot.borrow().clone().unwrap();
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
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
        vcx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::overlay::CommandPalette), cx)
        });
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
            let focus = e.focus.clone();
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
                let focus = editor.read(cx).focus.clone();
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
        use gpui_kit::{AppContext as _, Modifiers, VisualTestContext};
        let (_d, p) = files(&[("a.md", "para\n")]);
        crate::ribbon::init_for_tests(cx);
        crate::ribbon::bind_keys_for_tests(cx);
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let ws = cx.new(|cx| Workspace::new(None, p, window, cx));
            *keep.borrow_mut() = Some(ws.clone());
            gpui_kit::base::Root::new(ws, window, cx)
        });
        let ws = slot.borrow().clone().unwrap();
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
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
            assert!(e.focus.is_focused(window));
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
                    let l = e.layout.as_ref().expect("painted");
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
        let hints =
            |vcx: &mut VisualTestContext| editor.update(vcx, |e, _| hints_of(e, [left, right]));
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
            let caret = |e: &mut crate::Editor, v| e.with_view(v, |e| (e.anchor, e.caret));
            let end = text.find(".png)").unwrap() + 5;
            assert_eq!(caret(e, left), Some((end, end)), "after the image");
            let world = text.find("world").unwrap();
            assert_eq!(caret(e, right), Some((world, world)), "still on \"world\"");
            assert_eq!(hints_of(e, [left, right]), [None, None]);
        });
    }

    fn hints_of(e: &mut crate::Editor, views: [crate::views::ViewId; 2]) -> [Option<usize>; 2] {
        views.map(|v| e.with_view(v, |e| e.drop_hint).unwrap())
    }

    /// Image files pasted in one pane, which loses focus to the other before
    /// they are copied: they replace the selection pasted over, in the
    /// pane that pasted. One pasted in a view closed meanwhile goes at the
    /// caret of the view left.
    #[gpui_kit::test]
    fn a_paste_lands_in_the_pane_that_pasted(cx: &mut TestAppContext) {
        use gpui_kit::{
            ClipboardEntry, ClipboardItem, ExternalPaths, Keystroke, VisualTestContext,
        };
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
            assert_eq!((e.anchor, e.caret), (0, 3), "the left selection is kept");
            let r = e.with_view(right, |e| (e.anchor, e.caret));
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
            let l = e.with_view(left, |e| (e.anchor, e.caret, cell(e)));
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
            let l = e.with_view(left, |e| (e.caret == e.anchor, cell(e)));
            assert_eq!(l, Some((true, Some((1, 1)))), "the left one in a cell");
        });
        crate::clipboard_html::set_for_test(None);
    }
}
