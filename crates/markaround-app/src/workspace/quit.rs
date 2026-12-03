//! Quit (macOS's app menu, Cmd+Q): every window closes as its own close
//! button would close it. The clean windows go first; then each window
//! with Dirty tabs in turn asks "Save changes?" for each. The app quits
//! once every window has closed; keeping a tab open stops the Quit, and
//! the windows still open stay.

use super::{Workspace, Workspaces};
use gpui_kit::*;

actions!(markaround, [Quit]);

/// Where a Quit has got to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Quitting {
    #[default]
    No,
    /// Closing the windows; one may be asking about a Dirty tab.
    Closing,
    /// Every window closed: the app was told to quit.
    Quit,
}

impl Global for Quitting {}

/// Carry on with a Quit each time a window closes. Call once at startup.
pub(crate) fn init(cx: &mut App) {
    cx.on_window_closed(|cx, _| step(cx)).detach();
}

pub(crate) fn quit(cx: &mut App) {
    cx.set_global(Quitting::Closing);
    step(cx);
}

/// A Dirty tab was kept open: the Quit stops there.
pub(super) fn cancel(cx: &mut App) {
    if state(cx) == Quitting::Closing {
        cx.set_global(Quitting::No);
    }
}

pub(super) fn state(cx: &App) -> Quitting {
    cx.try_global::<Quitting>().copied().unwrap_or_default()
}

/// Close the clean windows, then ask the first Dirty one, which carries
/// on once it closes. With none left, quit.
fn step(cx: &mut App) {
    if state(cx) != Quitting::Closing {
        return;
    }
    let mut windows: Vec<_> = cx
        .try_global::<Workspaces>()
        .map_or(vec![], |all| all.0.clone())
        .into_iter()
        .filter_map(|(handle, ws)| Some((handle, ws.upgrade()?)))
        // A window already gone asks nothing.
        .filter(|(handle, _)| handle.update(cx, |_, _, _| ()).is_ok())
        .collect();
    windows.sort_by_key(|(_, ws)| ws.read(cx).is_dirty(cx));
    for (handle, ws) in windows {
        let asking = handle.update(cx, |_, window, cx| {
            ws.update(cx, |ws: &mut Workspace, cx| {
                let closes = ws.should_close(window, cx);
                if closes {
                    window.remove_window();
                }
                !closes
            })
        });
        if asking.unwrap_or(false) {
            return;
        }
    }
    cx.set_global(Quitting::Quit);
    cx.quit();
}

#[cfg(test)]
mod tests {
    use super::{quit, state, Quitting};
    use crate::workspace::tests::{files, type_in, workspace};
    use gpui_kit::TestAppContext;

    fn alive(
        cx: &mut TestAppContext,
        w: gpui_kit::WindowHandle<crate::workspace::Workspace>,
    ) -> bool {
        w.update(cx, |_, _, _| ()).is_ok()
    }

    /// Quit closes the clean windows, asks about each Dirty tab, and quits
    /// only once every window has closed.
    #[gpui_kit::test]
    fn quit_asks_each_dirty_tab_then_quits(cx: &mut TestAppContext) {
        cx.update(super::init);
        let (_d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
        let dirty = workspace(cx, vec![p[0].clone()]);
        let clean = workspace(cx, vec![p[1].clone()]);
        type_in(cx, dirty, 0, "x");
        cx.update(quit);
        cx.run_until_parked();
        assert!(!alive(cx, clean));
        assert!(alive(cx, dirty));
        assert!(cx.pending_prompt().unwrap().0.contains("a.md"));
        assert_eq!(cx.update(|cx| state(cx)), Quitting::Closing);
        cx.simulate_prompt_answer("Don't Save");
        cx.run_until_parked();
        assert!(!alive(cx, dirty));
        assert_eq!(cx.update(|cx| state(cx)), Quitting::Quit);
    }

    /// Keeping a Dirty tab stops the Quit: its window stays, and closing
    /// it later does not quit.
    #[gpui_kit::test]
    fn keeping_a_dirty_tab_stops_the_quit(cx: &mut TestAppContext) {
        cx.update(super::init);
        let (_d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
        let dirty = workspace(cx, vec![p[0].clone()]);
        let other = workspace(cx, vec![p[1].clone()]);
        type_in(cx, other, 0, "y");
        type_in(cx, dirty, 0, "x");
        cx.update(quit);
        cx.run_until_parked();
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| state(cx)), Quitting::No);
        assert!(!cx.has_pending_prompt(), "the other window is not asked");
        assert!(alive(cx, dirty) && alive(cx, other));
        // Closing them now is an ordinary close.
        for w in [dirty, other] {
            w.update(cx, |ws, window, cx| ws.should_close(window, cx))
                .unwrap();
            cx.simulate_prompt_answer("Don't Save");
            cx.run_until_parked();
        }
        assert!(!alive(cx, dirty) && !alive(cx, other));
        assert_eq!(cx.update(|cx| state(cx)), Quitting::No);
    }
}
