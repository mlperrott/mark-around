//! The app-wide commands: About and Quit, which work with no window open,
//! and on macOS the app menu that holds them with Services and Hide.
//!
//! The other platforms have no menu bar: About is in the Command Palette
//! and beside the Ribbon, and a window closes with its own close button.
//!
//! There is no Edit menu: the Editor takes Undo, Cut, Copy, Paste and
//! Select All as keystrokes, and a menu item with those shortcuts would
//! take them first.

use crate::about::About;
use crate::workspace::Quit;
use gpui_kit::*;

actions!(markaround, [Hide, HideOthers, ShowAll]);

pub(crate) fn init(cx: &mut App) {
    crate::workspace::init_quit(cx);
    // A Workspace runs About in its own window; these run when none does.
    cx.on_action(|_: &About, cx| crate::workspace::about_anywhere(cx));
    cx.on_action(|_: &Quit, cx| crate::workspace::quit(cx));
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
        ]);
        cx.set_menus([Menu::new("MarkAround").items([
            MenuItem::action("About MarkAround", About),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide MarkAround", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            MenuItem::action("Quit MarkAround", Quit),
        ])]);
    }
}
