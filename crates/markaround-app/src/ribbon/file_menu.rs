//! The Ribbon's File menu (Windows and Linux, which have no menu bar):
//! a "File" button at the left end of the tab strip opening a menu of the
//! file commands, About and Quit (`app_menu::file_menu`). Each item runs
//! the same Action as its shortcut and palette entry, on the active
//! Document (or the window, with none).
//!
//! The menu is gpui-kit's PopupMenu, a Menu of MenuItems for assistive
//! technology, moved through with Up and Down, chosen with Enter and
//! closed with Escape or a click away. KeyTips open it with F, as Office's
//! File tab, and it takes the keyboard; closing it gives the keyboard back.

use super::*;
use gpui_kit::component::menu::PopupMenu;

/// The File menu's KeyTip, among the tabs'.
pub(crate) const FILE_TIP: &str = "F";

/// Whether the Ribbon has a File menu: not on macOS, whose menu bar has one.
pub(crate) fn shown() -> bool {
    !cfg!(target_os = "macos")
}

impl Ribbon {
    /// Open the File menu, with the keyboard in it. KeyTips and the
    /// Collapsed overlay end; its commands go to the active Document, or
    /// with none to where the keyboard was.
    pub(crate) fn open_file_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !shown() || self.file_menu.is_some() {
            return;
        }
        self.keytips = keytips::KeyTips::Off;
        self.close_overlay(false, window, cx);
        let prev = self.prev_focus.take();
        let context = self.target.clone().or(prev).or_else(|| window.focused(cx));
        let menu = PopupMenu::build(window, cx, move |mut m, _, _| {
            if let Some(c) = context {
                m = m.action_context(c);
            }
            for item in crate::app_menu::file_menu() {
                m = match item {
                    MenuItem::Action { name, action, .. } => m.menu(name, action),
                    _ => m.separator(),
                };
            }
            m
        });
        let sub = cx.subscribe_in(&menu, window, |r, _, _: &DismissEvent, _, cx| {
            r.file_menu = None;
            cx.notify();
        });
        menu.focus_handle(cx).focus(window, cx);
        self.file_menu = Some((menu, sub));
        cx.notify();
    }

    /// Close the File menu without choosing; the keyboard goes back.
    pub(crate) fn close_file_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.file_menu.take().is_some() {
            if let Some(t) = self.target.clone() {
                window.focus(&t, cx);
            }
            cx.notify();
        }
    }

    pub(crate) fn file_menu_open(&self) -> bool {
        self.file_menu.is_some()
    }

    /// The File button and its menu, at the left end of the tab strip.
    pub(crate) fn file_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.file_menu_open();
        let trigger = Button::new("file-menu")
            .ghost()
            .label("File")
            .debug_selector(|| "ribbon-file".into())
            .accessibility_label("File")
            .tooltip("File")
            .aria_expanded(open)
            .selected(open);
        let menu = self.file_menu.as_ref().map(|m| m.0.clone());
        let me = cx.entity().downgrade();
        let popover = Popover::new("file-menu-popover")
            .appearance(false)
            .overlay_closable(false)
            .trigger(trigger)
            .open(open)
            .on_open_change(move |open, window, cx| {
                let _ = me.update(cx, |r, cx| {
                    if *open {
                        r.keytips_off(false, window, cx);
                        r.open_file_menu(window, cx);
                    } else {
                        r.close_file_menu(window, cx);
                    }
                });
            })
            .content(move |_, _, _| match &menu {
                Some(m) => m.clone().into_any_element(),
                None => div().into_any_element(),
            });
        match self.file_badge() {
            Some(badge) => div()
                .relative()
                .child(popover)
                .child(badge)
                .into_any_element(),
            None => popover.into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::workspace::Workspace;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Entity, Modifiers, ModifiersChangedEvent, Role, TestAppContext,
        VisualTestContext,
    };

    fn window(
        cx: &mut TestAppContext,
    ) -> (tempfile::TempDir, Entity<Workspace>, VisualTestContext) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.md");
        std::fs::write(&p, "word\n").unwrap();
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let ws = cx.new(|cx| Workspace::new(None, vec![p], window, cx));
            *keep.borrow_mut() = Some(ws.clone());
            gpui_kit::base::Root::new(ws, window, cx)
        });
        let ws: Entity<Workspace> = slot.borrow().clone().unwrap();
        let cx = VisualTestContext::from_window(w.into(), cx);
        cx.run_until_parked();
        (d, ws, cx)
    }

    fn items(cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|window, _| {
            window
                .within("popup-menu")
                .find_all_by_role(Role::MenuItem)
                .into_iter()
                .map(|b| b.label().unwrap_or_default().to_string())
                .collect()
        })
    }

    /// The File button opens a menu of the file commands; Down and Enter
    /// choose one, which runs on the window.
    #[gpui_kit::test]
    fn the_file_button_opens_a_menu_of_file_commands(cx: &mut TestAppContext) {
        let (_d, ws, mut cx) = window(cx);
        let ribbon = ws.read_with(&cx, |ws, _| ws.ribbon().clone());
        let file = cx.debug_bounds("ribbon-file").expect("the File button");
        cx.simulate_click(file.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(ribbon.read_with(&cx, |r, _| r.file_menu_open()));
        let shown = items(&mut cx);
        for want in [
            "New File",
            "Open File…",
            "Save",
            "Save As…",
            "Close Tab",
            "Quit",
        ] {
            assert!(
                shown.iter().any(|s| s.contains(want)),
                "{want} in {shown:?}"
            );
        }
        let menu = cx.update(|window, _| window.find_all("popup-menu"));
        assert_eq!(menu.len(), 1);
        assert_eq!(menu[0].role(), Some(Role::Menu));
        // The first item is New File.
        cx.simulate_keystrokes("down enter");
        cx.run_until_parked();
        assert!(!ribbon.read_with(&cx, |r, _| r.file_menu_open()));
        assert_eq!(ws.read_with(&cx, |ws, _| ws.editors().count()), 2);
    }

    /// KeyTips open it with F; Escape closes it and the keyboard is back
    /// in the Document.
    #[gpui_kit::test]
    fn keytips_open_the_file_menu(cx: &mut TestAppContext) {
        let (_d, ws, mut cx) = window(cx);
        let ribbon = ws.read_with(&cx, |ws, _| ws.ribbon().clone());
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        let focus = e.read_with(&cx, |e, _| e.focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        for m in [Modifiers::alt(), Modifiers::none()] {
            cx.simulate_event(ModifiersChangedEvent {
                modifiers: m,
                capslock: Default::default(),
            });
        }
        cx.run_until_parked();
        assert!(cx.debug_bounds("keytip-F").is_some(), "File's badge");
        cx.simulate_keystrokes("f");
        cx.run_until_parked();
        assert!(ribbon.read_with(&cx, |r, _| r.file_menu_open()));
        assert!(ribbon.read_with(&cx, |r, _| r.keytips().is_off()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!ribbon.read_with(&cx, |r, _| r.file_menu_open()));
        assert!(cx.update(|window, _| focus.is_focused(window)));
    }
}
