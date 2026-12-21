//! The app's windows: opening them, and what is asked of any one of them.

use super::*;

/// Every window's Workspace, so a file open in one window is shown there
/// rather than opened twice, and Quit can close each.
#[derive(Default)]
pub(super) struct Workspaces(pub(super) Vec<(AnyWindowHandle, WeakEntity<Workspace>)>);

impl Global for Workspaces {}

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
    // The first window of a launch opens where the last one used was;
    // later ones cascade from the active window (`placement.rs`).
    let placed = crate::placement::opening(cx);
    let options = WindowOptions {
        // Matches the .desktop file, so Linux desktops find the icon and
        // file associations (packaging/linux).
        app_id: Some(crate::os_open::APP_ID.into()),
        icon: crate::icon::window_icon(),
        window_bounds: placed.bounds,
        display_id: placed.display,
        window_min_size: Some(size(px(WINDOW_MIN_W), px(WINDOW_MIN_H))),
        ..WindowOptions::default()
    };
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        crate::placement::opened(window, &placed, cx);
        let ws = cx.new(|cx| {
            // Where it is, kept for the next launch.
            cx.observe_window_bounds(window, |_, window, cx| crate::placement::moved(window, cx))
                .detach();
            cx.observe_window_activation(window, |_, window, cx| {
                crate::placement::note(window, cx)
            })
            .detach();
            // Shown: macOS makes a new window active while it is still
            // hidden, when it is not noted.
            cx.observe_window_visibility(window, |_, _, window, cx| {
                crate::placement::note(window, cx)
            })
            .detach();
            // Moved to another display, which its bounds may not say.
            cx.observe_window_display(window, |_, window, cx| crate::placement::note(window, cx))
                .detach();
            Workspace::new(folder, paths, window, cx)
        });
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
pub(super) fn tell_cannot_open(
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
pub(super) fn in_some_window(cx: &mut App, then: impl FnOnce(AnyWindowHandle, &mut App) + 'static) {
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

/// Open `path`, which the user chose from a list, as the OS's open would.
/// Not while a window has a dialog or a "Save changes?" up.
pub(crate) fn open_chosen(path: PathBuf, cx: &mut App) {
    // As `open_anywhere`: the Action runs inside a window's update.
    cx.defer(move |cx| {
        if !busy_anywhere(cx) {
            crate::os_open::open_in_turn(vec![path], cx);
        }
    });
}

/// Open `path` as the OS's open would, in Source Mode (the settings file,
/// which is not Markdown); one already open keeps its View Mode. Not while
/// a window has a dialog or a "Save changes?" up.
pub(crate) fn open_as_source(path: PathBuf, cx: &mut App) {
    // As `open_anywhere`: the Action runs inside a window's update.
    cx.defer(move |cx| {
        if busy_anywhere(cx) {
            return;
        }
        let was_open = crate::lifecycle::editor_for(&path, cx).is_some();
        crate::window_queue::queued(cx, move |cx| {
            let opening = crate::os_open::open(vec![path.clone()], cx);
            cx.spawn(async move |cx| {
                opening.await;
                if was_open {
                    return;
                }
                cx.update(|cx| {
                    let Some(id) = crate::lifecycle::editor_for(&path, cx) else {
                        return;
                    };
                    let editor = all(cx).into_iter().find_map(|(_, ws)| {
                        ws.read(cx).editors().find(|e| e.entity_id() == id).cloned()
                    });
                    if let Some(e) = editor {
                        e.update(cx, |e, cx| {
                            e.set_view_mode(crate::live::ViewMode::Source);
                            cx.notify();
                        });
                    }
                });
            })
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
pub(super) fn dialog_up(window: &mut Window, cx: &mut App) -> bool {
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
pub(super) struct OpenPanelUp(std::rc::Rc<std::cell::Cell<bool>>);

impl Drop for OpenPanelUp {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// Claim the app's one Open panel; None while one is already up.
pub(super) fn open_panel(cx: &mut App) -> Option<OpenPanelUp> {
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
