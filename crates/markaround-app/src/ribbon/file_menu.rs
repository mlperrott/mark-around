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

/// The File menu while it is open: the menu, where the keyboard goes back
/// to when it closes with no Document, and the subscription to its
/// closing.
pub(crate) struct FileMenu {
    menu: Entity<PopupMenu>,
    back: Option<FocusHandle>,
    _dismiss: Subscription,
}

impl Ribbon {
    /// Open the File menu, with the keyboard in it. KeyTips and the
    /// Collapsed overlay end; its commands go to the active Document, or
    /// with none to where the keyboard was before KeyTips (or, opened by a
    /// click, from the menu up to the window). Save and Save As are off
    /// without a writable Document, Close Tab without a Document.
    pub(crate) fn open_file_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !shown() || self.file_menu.is_some() {
            return;
        }
        self.keytips = keytips::KeyTips::Off;
        self.close_overlay(false, window, cx);
        let prev = self.prev_focus.take();
        let context = self.target.clone().or(prev);
        let editor = self.editor.as_ref().and_then(WeakEntity::upgrade);
        let has_doc = editor.is_some();
        let writable = editor.is_some_and(|e| e.read(cx).read_only.is_none());
        let back = context.clone();
        let menu = PopupMenu::build(window, cx, move |mut m, window, cx| {
            if let Some(c) = context {
                m = m.action_context(c);
            }
            for item in crate::app_menu::file_menu(crate::recent::list(cx)) {
                m = match item {
                    MenuItem::Action { name, action, .. } => {
                        let a = action.as_any();
                        let on = if a.is::<crate::edit::Save>() || a.is::<crate::edit::SaveAs>() {
                            writable
                        } else if a.is::<crate::workspace::CloseTab>() {
                            has_doc
                        } else {
                            true
                        };
                        m.menu_with_enable(name, action, on)
                    }
                    // Open Recent: a menu of plain items.
                    MenuItem::Submenu(menu) => {
                        let items = menu.items;
                        m.submenu(menu.name, window, cx, move |mut m, _, _| {
                            for item in &items {
                                m = match item {
                                    MenuItem::Action {
                                        name,
                                        action,
                                        disabled,
                                        ..
                                    } => m.menu_with_enable(
                                        name.clone(),
                                        action.boxed_clone(),
                                        !disabled,
                                    ),
                                    _ => m.separator(),
                                };
                            }
                            m
                        })
                    }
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
        self.file_menu = Some(FileMenu {
            menu,
            back,
            _dismiss: sub,
        });
        cx.notify();
    }

    /// Close the File menu without choosing; the keyboard goes back to the
    /// active Document, or with none to where it was before KeyTips.
    pub(crate) fn close_file_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(m) = self.file_menu.take() {
            if let Some(t) = self.target.clone().or(m.back) {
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
        let menu = self.file_menu.as_ref().map(|m| m.menu.clone());
        let me = cx.entity().downgrade();
        let mut popover = Popover::new("file-menu-popover")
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
        // Opened by KeyTips, the Popover would move the keyboard to itself
        // after the frame, away from the menu.
        if let Some(m) = &self.file_menu {
            popover = popover.track_focus(&m.menu.focus_handle(cx));
        }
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
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    fn window(
        cx: &mut TestAppContext,
        names: &[&str],
    ) -> (tempfile::TempDir, Entity<Workspace>, VisualTestContext) {
        let d = tempfile::tempdir().unwrap();
        let paths: Vec<_> = names
            .iter()
            .map(|n| {
                let p = d.path().join(n);
                std::fs::write(&p, "word\n").unwrap();
                p
            })
            .collect();
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        let (ws, cx) = crate::test_support::open_workspace(cx, None, paths);
        (d, ws, cx)
    }

    /// macOS has its File menu in the menu bar: the Ribbon has none.
    #[cfg(target_os = "macos")]
    #[gpui_kit::test]
    fn there_is_no_file_button_on_macos(cx: &mut TestAppContext) {
        let (_d, ws, mut cx) = window(cx, &["a.md"]);
        let ribbon = ws.read_with(&cx, |ws, _| ws.ribbon().clone());
        assert!(cx.debug_bounds("ribbon-file").is_none());
        ribbon.update_in(&mut cx, |r, window, cx| r.open_file_menu(window, cx));
        assert!(!ribbon.read_with(&cx, |r, _| r.file_menu_open()));
    }

    #[cfg(not(target_os = "macos"))]
    mod windows_and_linux {
        use super::window;
        use crate::ribbon::Ribbon;
        use crate::workspace::Workspace;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::TestAppContext;
        use gpui_kit::{Entity, Modifiers, ModifiersChangedEvent, Role, VisualTestContext};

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

        /// Click item `name` of the open File menu: whether it ran (a
        /// disabled item leaves the menu open).
        fn runs(cx: &mut VisualTestContext, ribbon: &Entity<Ribbon>, name: &str) -> bool {
            let at = cx.update(|window, _| {
                window
                    .within("popup-menu")
                    .find_all_by_role(Role::MenuItem)
                    .into_iter()
                    .find(|b| b.label().is_some_and(|l| l.starts_with(name)))
                    .unwrap_or_else(|| panic!("{name} in the File menu"))
                    .bounds()
                    .center()
            });
            cx.simulate_click(at, Modifiers::none());
            cx.run_until_parked();
            !ribbon.read_with(cx, |r, _| r.file_menu_open())
        }

        fn click_file(cx: &mut VisualTestContext) {
            let file = cx.debug_bounds("ribbon-file").expect("the File button");
            cx.simulate_click(file.center(), Modifiers::none());
            cx.run_until_parked();
        }

        fn keytips(cx: &mut VisualTestContext) {
            for m in [Modifiers::alt(), Modifiers::none()] {
                cx.simulate_event(ModifiersChangedEvent {
                    modifiers: m,
                    capslock: Default::default(),
                });
            }
            cx.run_until_parked();
        }

        fn focus_editor(
            ws: &Entity<Workspace>,
            cx: &mut VisualTestContext,
        ) -> gpui_kit::FocusHandle {
            let e = ws.read_with(cx, |ws, _| ws.active_editor().cloned().unwrap());
            let focus = e.read_with(cx, |e, _| e.view.focus.clone());
            cx.update(|window, cx| window.focus(&focus, cx));
            cx.run_until_parked();
            focus
        }

        /// The File button opens a menu of the file commands; Down and Enter
        /// choose one, which runs on the window.
        #[gpui_kit::test]
        fn the_file_button_opens_a_menu_of_file_commands(cx: &mut TestAppContext) {
            let (_d, ws, mut cx) = window(cx, &["a.md"]);
            let ribbon = ws.read_with(&cx, |ws, _| ws.ribbon().clone());
            click_file(&mut cx);
            assert!(ribbon.read_with(&cx, |r, _| r.file_menu_open()));
            let shown = items(&mut cx);
            for want in [
                "New File",
                "Open File…",
                "Open Recent",
                "Save",
                "Save As…",
                "Close Tab",
                "Settings…",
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

        /// KeyTips open it with F, with the keyboard in it: Escape closes
        /// it and the keyboard is back in the Document; Down and Enter
        /// choose an item.
        #[gpui_kit::test]
        fn keytips_open_the_file_menu(cx: &mut TestAppContext) {
            let (_d, ws, mut cx) = window(cx, &["a.md"]);
            let ribbon = ws.read_with(&cx, |ws, _| ws.ribbon().clone());
            let focus = focus_editor(&ws, &mut cx);
            keytips(&mut cx);
            assert!(cx.debug_bounds("keytip-F").is_some(), "File's badge");
            cx.simulate_keystrokes("f");
            cx.run_until_parked();
            assert!(ribbon.read_with(&cx, |r, _| r.file_menu_open()));
            assert!(ribbon.read_with(&cx, |r, _| r.keytips().is_off()));
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
            assert!(!ribbon.read_with(&cx, |r, _| r.file_menu_open()));
            assert!(cx.update(|window, _| focus.is_focused(window)));
            keytips(&mut cx);
            cx.simulate_keystrokes("f");
            cx.run_until_parked();
            // The first item is New File.
            cx.simulate_keystrokes("down enter");
            cx.run_until_parked();
            assert!(!ribbon.read_with(&cx, |r, _| r.file_menu_open()));
            assert_eq!(ws.read_with(&cx, |ws, _| ws.editors().count()), 2);
        }

        /// Opened from KeyTips with no Document, the menu gives the
        /// keyboard back to where it was when it closes: by Escape, or by a
        /// new Display Mode.
        #[gpui_kit::test]
        fn with_no_document_the_keyboard_goes_back(cx: &mut TestAppContext) {
            // An empty Folder's window: no Document.
            let d = tempfile::tempdir().unwrap();
            let dir = d.path().to_path_buf();
            crate::ribbon::init_for_tests(cx);
            cx.update(crate::bind_all_keys);
            let (ws, mut cx) = crate::test_support::open_workspace(cx, Some(dir), vec![]);
            assert_eq!(ws.read_with(&cx, |ws, _| ws.editors().count()), 0);
            let ribbon = ws.read_with(&cx, |ws, _| ws.ribbon().clone());
            let elsewhere = cx.update(|window, cx| {
                let f = ws.read(cx).focus_for_tests();
                window.focus(&f, cx);
                f
            });
            cx.run_until_parked();
            for close in ["escape", "display"] {
                ribbon.update_in(&mut cx, |r, window, cx| r.toggle_keytips(window, cx));
                cx.run_until_parked();
                cx.simulate_keystrokes("f");
                cx.run_until_parked();
                assert!(ribbon.read_with(&cx, |r, _| r.file_menu_open()));
                assert!(!cx.update(|window, _| elsewhere.is_focused(window)));
                if close == "escape" {
                    cx.simulate_keystrokes("escape");
                } else {
                    ribbon.update_in(&mut cx, |r, window, cx| {
                        r.set_display(crate::ribbon::DisplayMode::Collapsed, window, cx)
                    });
                }
                cx.run_until_parked();
                assert!(!ribbon.read_with(&cx, |r, _| r.file_menu_open()), "{close}");
                assert!(
                    cx.update(|window, _| elsewhere.is_focused(window)),
                    "{close}"
                );
            }
        }

        /// A click on the File button while its menu is open closes it,
        /// however it was opened.
        #[gpui_kit::test]
        fn the_file_button_closes_its_menu(cx: &mut TestAppContext) {
            let (_d, ws, mut cx) = window(cx, &["a.md"]);
            let ribbon = ws.read_with(&cx, |ws, _| ws.ribbon().clone());
            let focus = focus_editor(&ws, &mut cx);
            for keys in [false, true] {
                if keys {
                    keytips(&mut cx);
                    cx.simulate_keystrokes("f");
                    cx.run_until_parked();
                } else {
                    click_file(&mut cx);
                }
                assert!(ribbon.read_with(&cx, |r, _| r.file_menu_open()));
                // A frame between the press and the release, as a person's
                // click has.
                let file = cx.debug_bounds("ribbon-file").unwrap().center();
                cx.simulate_mouse_down(file, gpui_kit::MouseButton::Left, Modifiers::none());
                cx.run_until_parked();
                cx.simulate_mouse_up(file, gpui_kit::MouseButton::Left, Modifiers::none());
                cx.run_until_parked();
                assert!(
                    !ribbon.read_with(&cx, |r, _| r.file_menu_open()),
                    "keys {keys}"
                );
                assert!(
                    cx.update(|window, _| focus.is_focused(window)),
                    "keys {keys}"
                );
            }
            click_file(&mut cx);
            assert!(ribbon.read_with(&cx, |r, _| r.file_menu_open()));
        }

        /// The menu is for the Document it opened on: another tab, a new
        /// Display Mode, closes it; KeyTips wait for it; a read-only
        /// Document cannot be saved from it.
        #[gpui_kit::test]
        fn the_menu_does_not_outlive_its_document(cx: &mut TestAppContext) {
            let (_d, ws, mut cx) = window(cx, &["a.md", "b.md"]);
            let ribbon = ws.read_with(&cx, |ws, _| ws.ribbon().clone());
            focus_editor(&ws, &mut cx);
            click_file(&mut cx);
            assert!(ribbon.read_with(&cx, |r, _| r.file_menu_open()));
            // Alt does not show KeyTips over it.
            ribbon.update_in(&mut cx, |r, window, cx| r.toggle_keytips(window, cx));
            assert!(ribbon.read_with(&cx, |r, _| r.keytips().is_off()));
            assert!(ribbon.read_with(&cx, |r, _| r.file_menu_open()));
            // Another tab.
            cx.dispatch_action(crate::workspace::NextTab);
            cx.run_until_parked();
            assert!(!ribbon.read_with(&cx, |r, _| r.file_menu_open()));
            // Another Display Mode.
            click_file(&mut cx);
            assert!(ribbon.read_with(&cx, |r, _| r.file_menu_open()));
            ribbon.update_in(&mut cx, |r, window, cx| {
                r.set_display(crate::ribbon::DisplayMode::Collapsed, window, cx)
            });
            cx.run_until_parked();
            assert!(!ribbon.read_with(&cx, |r, _| r.file_menu_open()));
            // Read-only.
            let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
            e.update(&mut cx, |e, cx| {
                e.read_only = Some("read-only".into());
                cx.notify();
            });
            cx.run_until_parked();
            click_file(&mut cx);
            assert!(!runs(&mut cx, &ribbon, "Save"));
            assert!(!runs(&mut cx, &ribbon, "Save As"));
            assert!(runs(&mut cx, &ribbon, "Close Tab"));
            assert_eq!(ws.read_with(&cx, |ws, _| ws.editors().count()), 1);
        }
    }
}
