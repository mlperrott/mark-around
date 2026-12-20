//! Display Modes and KeyTips in a whole window: a Workspace with its
//! Ribbon, driven by keystrokes, modifier changes and clicks.

use super::keytips::{tips, KeyTips, TAB_TIPS};
use super::{DisplayMode, Ribbon, RibbonTab};
use crate::settings::UserSettings;
use crate::Editor;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Entity, Modifiers, ModifiersChangedEvent, MouseButton, Role, TestAppContext, VisualTestContext,
};

struct Win {
    vcx: VisualTestContext,
    ribbon: Entity<Ribbon>,
    editor: Entity<Editor>,
}

/// A window on a Document holding `text`, the keyboard in it.
fn window(cx: &mut TestAppContext, text: &str) -> (tempfile::TempDir, Win) {
    open(cx, text, false)
}

/// The same, with the Document's directory as the window's Folder if
/// `folder`.
fn open(cx: &mut TestAppContext, text: &str, folder: bool) -> (tempfile::TempDir, Win) {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.md");
    std::fs::write(&p, text).unwrap();
    let folder = folder.then(|| d.path().to_path_buf());
    super::init_for_tests(cx);
    super::bind_keys_for_tests(cx);
    let (ws, mut vcx) = crate::test_support::open_workspace(cx, folder, vec![p]);
    let (ribbon, editor) = ws.read_with(&vcx, |ws, _| {
        (ws.ribbon().clone(), ws.active_editor().cloned().unwrap())
    });
    let focus = editor.read_with(&vcx, |e, _| e.view.focus.clone());
    vcx.update(|window, cx| window.focus(&focus, cx));
    vcx.run_until_parked();
    (
        d,
        Win {
            vcx,
            ribbon,
            editor,
        },
    )
}

impl Win {
    fn keytips(&self) -> KeyTips {
        self.ribbon.read_with(&self.vcx, |r, _| r.keytips().clone())
    }

    fn text(&self) -> String {
        self.editor.read_with(&self.vcx, |e, _| e.buffer.text())
    }

    fn modifiers(&mut self, m: Modifiers) {
        self.vcx.simulate_event(ModifiersChangedEvent {
            modifiers: m,
            capslock: Default::default(),
        });
        self.vcx.run_until_parked();
    }

    /// Press and release Alt alone.
    fn lone_alt(&mut self) {
        self.modifiers(Modifiers::alt());
        self.modifiers(Modifiers::none());
    }

    /// The KeyTips shortcut, or a lone Alt for "alt".
    fn press(&mut self, trigger: &str) {
        if trigger == "alt" {
            self.lone_alt();
        } else {
            self.keys(trigger);
        }
    }

    fn keys(&mut self, keys: &str) {
        self.vcx.simulate_keystrokes(keys);
        self.vcx.run_until_parked();
    }

    /// The labels of the buttons in the open tab's bar.
    fn bar_buttons(&mut self) -> Vec<String> {
        self.vcx.update(|window, _| {
            window
                .within("ribbon-tab")
                .find_all_by_role(Role::Button)
                .into_iter()
                .map(|b| b.label().unwrap_or_default().to_string())
                .collect()
        })
    }

    fn set_display(&mut self, mode: DisplayMode) {
        self.vcx.update(|_, cx| mode.choose(cx));
        self.vcx.run_until_parked();
    }

    fn overlay_open(&self) -> bool {
        self.ribbon.read_with(&self.vcx, |r, _| r.overlay_open())
    }

    /// The keyboard is in the Document.
    fn in_document(&mut self) -> bool {
        let focus = self
            .editor
            .read_with(&self.vcx, |e, _| e.view.focus.clone());
        self.vcx.update(|window, _| focus.is_focused(window))
    }

    fn ribbon_has_keyboard(&mut self) -> bool {
        let r = self.ribbon.clone();
        self.vcx
            .update(|window, cx| r.read(cx).has_keyboard(window, cx))
    }

    fn click(&mut self, selector: &'static str) {
        let at = self.vcx.debug_bounds(selector).expect(selector).center();
        self.vcx.simulate_click(at, Modifiers::none());
        self.vcx.run_until_parked();
    }

    fn badge(&mut self, keys: &str) -> bool {
        self.vcx
            .debug_bounds(format!("keytip-{keys}").leak())
            .is_some()
    }
}

fn shortcut() -> &'static str {
    super::default_keytips_shortcut()
}

#[gpui_kit::test]
fn the_shortcut_shows_keytips_and_a_command_key_runs_its_action(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    w.editor
        .update(&mut w.vcx, |e, _| e.move_to(2, false, false));
    w.keys(shortcut());
    assert_eq!(w.keytips(), KeyTips::Tabs(String::new()));
    assert!(w.badge("H") && w.badge("N") && w.badge("W"));
    // No table at the caret: no Table Tools, so no badge for it.
    assert!(!w.badge("JT"));
    // H opens Home and badges its commands; B is Bold, the same Action
    // as its button.
    w.keys("h");
    assert_eq!(w.keytips(), KeyTips::Commands(String::new()));
    assert!(w.badge("B") && w.badge("0–6"));
    w.keys("b");
    assert_eq!(w.text(), "**word**\n");
    assert!(w.keytips().is_off());
    // "KeyTips off" is said after the command, at the caret it moved, so
    // the live region still says it.
    let (caret, notice) = w
        .editor
        .read_with(&w.vcx, |e, _| (e.view.caret, e.view.a11y_notice.clone()));
    assert_eq!(caret, 4);
    assert_eq!(notice, Some((caret, "KeyTips off".to_string())));
    // The keyboard is back in the Document.
    w.keys("x");
    assert!(w.text().contains('x'));
}

#[gpui_kit::test]
fn two_letter_keytips_narrow_and_escape_steps_back(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "- item\n");
    w.editor
        .update(&mut w.vcx, |e, _| e.move_to(4, false, false));
    w.keys(shortcut());
    w.keys("h a");
    assert_eq!(w.keytips(), KeyTips::Commands("A".into()));
    assert!(w.badge("AI") && !w.badge("B"));
    // Escape first forgets the half-typed KeyTip, then goes back to the
    // tabs, then closes.
    w.keys("escape");
    assert_eq!(w.keytips(), KeyTips::Commands(String::new()));
    w.keys("escape");
    assert_eq!(w.keytips(), KeyTips::Tabs(String::new()));
    w.keys("escape");
    assert!(w.keytips().is_off());
    w.keys(shortcut());
    w.keys("h a i");
    assert_eq!(w.text(), "  - item\n");
    // Letters no KeyTip starts with do nothing, and type nothing.
    w.keys(shortcut());
    w.keys("z h z");
    assert_eq!(w.keytips(), KeyTips::Commands(String::new()));
    assert_eq!(w.text(), "  - item\n");
    // The shortcut again hides them.
    w.keys(shortcut());
    assert!(w.keytips().is_off());
}

#[gpui_kit::test]
fn disabled_commands_have_dim_badges_and_do_nothing(cx: &mut TestAppContext) {
    let doc = "| a | b |\n|---|---|\n| 1 | 2 |\n";
    let (_d, mut w) = window(cx, doc);
    let p = doc.find("1 |").unwrap() + 1;
    w.editor.update(&mut w.vcx, |e, cx| {
        e.move_to(p, false, false);
        cx.notify();
    });
    w.vcx.run_until_parked();
    w.keys(shortcut());
    // In a table, Table Tools has its KeyTip.
    assert!(w.badge("JT"));
    w.keys("h");
    // Block commands are off in a cell: Q (Blockquote) is shown dimmed and
    // does nothing.
    let q = w
        .ribbon
        .read_with(&w.vcx, |r, _| r.command("quote").unwrap().enabled);
    assert!(!q);
    assert!(w.badge("Q"));
    w.keys("q");
    assert_eq!(w.text(), doc);
    assert_eq!(w.keytips(), KeyTips::Commands(String::new()));
    w.keys("escape j t r b");
    assert_eq!(w.text().lines().count(), 4, "a row was inserted below");
}

#[gpui_kit::test]
fn a_lone_alt_shows_keytips_but_not_alt_with_a_key_or_a_click(cx: &mut TestAppContext) {
    if cfg!(target_os = "macos") {
        return; // Option types characters there: the shortcut only.
    }
    let (_d, mut w) = window(cx, "word\n");
    w.vcx.update(|window, _| window.activate_window());
    w.vcx.run_until_parked();
    w.lone_alt();
    assert_eq!(w.keytips(), KeyTips::Tabs(String::new()));
    // Alt again hides them.
    w.lone_alt();
    assert!(w.keytips().is_off());
    // Alt with a key in between is a shortcut, not a lone Alt.
    w.modifiers(Modifiers::alt());
    w.keys("alt-z");
    w.modifiers(Modifiers::none());
    assert!(w.keytips().is_off());
    // So is Alt with a click.
    w.modifiers(Modifiers::alt());
    let at = w.vcx.debug_bounds("keytip-none").map_or(
        gpui_kit::point(gpui_kit::px(200.), gpui_kit::px(200.)),
        |b| b.center(),
    );
    w.vcx
        .simulate_mouse_down(at, MouseButton::Left, Modifiers::alt());
    w.vcx
        .simulate_mouse_up(at, MouseButton::Left, Modifiers::alt());
    w.modifiers(Modifiers::none());
    assert!(w.keytips().is_off());
    // And a clean one after works again.
    w.lone_alt();
    assert_eq!(w.keytips(), KeyTips::Tabs(String::new()));
    w.lone_alt();
    // Alt held while the window loses focus and gets it back (Alt+Tab
    // away and back) is not a lone Alt either.
    w.modifiers(Modifiers::alt());
    w.vcx.deactivate_window();
    w.vcx.update(|window, _| window.activate_window());
    w.vcx.run_until_parked();
    w.modifiers(Modifiers::none());
    assert!(w.keytips().is_off());
}

#[gpui_kit::test]
fn no_keytips_while_an_ime_composes(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    w.editor
        .update(&mut w.vcx, |e, _| e.view.marked = Some(0..1));
    w.keys(shortcut());
    if !cfg!(target_os = "macos") {
        w.lone_alt();
    }
    assert!(w.keytips().is_off());
}

#[gpui_kit::test]
fn classic_mode_shows_labels_and_group_captions(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    let mut compact = w.bar_buttons();
    compact.sort();
    w.set_display(DisplayMode::Classic);
    assert_eq!(
        w.ribbon.read_with(&w.vcx, |r, _| r.display()),
        DisplayMode::Classic
    );
    // The same buttons, by the same names.
    let mut classic = w.bar_buttons();
    classic.sort();
    assert_eq!(classic, compact);
    // The Ribbon is taller, and the captions are drawn: their text is
    // laid out in the bar.
    let h = w.ribbon.read_with(&w.vcx, |r, _| r.display().height());
    assert!(h > DisplayMode::Compact.height() * 2.);
    let bold = w.vcx.debug_bounds("classic-Bold").expect("Bold's caption");
    let font = w
        .vcx
        .debug_bounds("caption-Font")
        .expect("the Font group's caption");
    assert!(
        font.top() > bold.top(),
        "group captions sit under the buttons"
    );
    // Compact has neither.
    w.set_display(DisplayMode::Compact);
    assert!(w.vcx.debug_bounds("classic-Bold").is_none());
    assert!(w.vcx.debug_bounds("caption-Font").is_none());
}

#[gpui_kit::test]
fn collapsed_mode_opens_a_tab_as_an_overlay_that_a_command_closes(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    w.set_display(DisplayMode::Collapsed);
    // Only the tabs: no bar.
    assert!(w.vcx.debug_bounds("face-Bold").is_none());
    let doc_top = |w: &mut Win| w.vcx.debug_bounds("ribbon-overlay").map(|b| b.top());
    assert!(doc_top(&mut w).is_none());
    let tab = w.vcx.debug_bounds("ribbon-tab-Home").expect("the Home tab");
    w.vcx.simulate_click(tab.center(), Modifiers::none());
    w.vcx.run_until_parked();
    assert!(w.ribbon.read_with(&w.vcx, |r, _| r.overlay_open()));
    assert!(w.bar_buttons().contains(&"Bold".to_string()));
    // The Ribbon kept its height: the overlay is over the Document.
    let h = w.ribbon.read_with(&w.vcx, |r, _| r.display().height());
    assert_eq!(h, DisplayMode::Collapsed.height());
    // Escape closes it.
    w.keys("escape");
    assert!(!w.ribbon.read_with(&w.vcx, |r, _| r.overlay_open()));
    // A command closes it.
    w.editor
        .update(&mut w.vcx, |e, _| e.move_to(2, false, false));
    w.vcx.simulate_click(tab.center(), Modifiers::none());
    w.vcx.run_until_parked();
    let bold = w.vcx.debug_bounds("face-Bold").expect("Bold");
    w.vcx.simulate_click(bold.center(), Modifiers::none());
    w.vcx.run_until_parked();
    assert_eq!(w.text(), "**word**\n");
    assert!(!w.ribbon.read_with(&w.vcx, |r, _| r.overlay_open()));
    // A click away closes it.
    w.vcx.simulate_click(tab.center(), Modifiers::none());
    w.vcx.run_until_parked();
    assert!(w.ribbon.read_with(&w.vcx, |r, _| r.overlay_open()));
    let away = gpui_kit::point(tab.center().x, tab.center().y + gpui_kit::px(300.));
    w.vcx.simulate_click(away, Modifiers::none());
    w.vcx.run_until_parked();
    assert!(!w.ribbon.read_with(&w.vcx, |r, _| r.overlay_open()));
    // KeyTips open a tab's overlay too.
    w.keys(shortcut());
    w.keys("n");
    assert!(w.ribbon.read_with(&w.vcx, |r, _| r.overlay_open()));
    assert_eq!(
        w.ribbon.read_with(&w.vcx, |r, _| r.tab()),
        RibbonTab::Insert
    );
    w.keys("escape");
    assert!(!w.ribbon.read_with(&w.vcx, |r, _| r.overlay_open()));
    assert_eq!(w.keytips(), KeyTips::Tabs(String::new()));
}

/// The Hidden Ribbon takes no height; KeyTips show its tab strip (and
/// a tab's commands as the Collapsed overlay), and it hides again when
/// they end.
#[gpui_kit::test]
fn the_hidden_ribbon_shows_its_tabs_only_for_keytips(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    w.set_display(DisplayMode::Hidden);
    let height = |w: &Win| w.ribbon.read_with(&w.vcx, |r, _| r.height());
    assert_eq!(height(&w), 0.0);
    assert!(w.vcx.debug_bounds("ribbon-tab-Home").is_none());
    w.keys(shortcut());
    assert_eq!(height(&w), DisplayMode::Collapsed.height());
    assert!(w.vcx.debug_bounds("ribbon-tab-Home").is_some());
    // A tab's KeyTip opens its overlay; a command's runs it, and the
    // Ribbon hides again.
    w.editor
        .update(&mut w.vcx, |e, _| e.move_to(2, false, false));
    w.keys("h");
    assert!(w.overlay_open());
    assert!(w.bar_buttons().contains(&"Bold".to_string()));
    w.keys("b");
    assert_eq!(w.text(), "**word**\n");
    assert!(!w.overlay_open());
    assert_eq!(height(&w), 0.0);
    assert!(w.in_document());
    // Escape steps back, then hides it.
    w.keys(shortcut());
    w.keys("h");
    w.keys("escape");
    assert_eq!(w.keytips(), KeyTips::Tabs(String::new()));
    assert_eq!(height(&w), DisplayMode::Collapsed.height());
    w.keys("escape");
    assert_eq!(height(&w), 0.0);
    assert!(w.in_document());
    // The mode cycles back to Compact.
    let m = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    w.keys(&format!("{m}-alt-shift-b"));
    assert_eq!(
        w.ribbon.read_with(&w.vcx, |r, _| r.display()),
        DisplayMode::Compact
    );
}

/// A menu opened from the Hidden Ribbon while KeyTips show it (the
/// Display Options, a dropdown in a tab's overlay) keeps it shown: the
/// keyboard going into the menu ends KeyTips, not the menu. Closed, it
/// gives the keyboard back.
#[gpui_kit::test]
fn a_menu_keeps_the_hidden_ribbon_shown(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    // Focus listeners only run in the active window.
    w.vcx.update(|window, _| window.activate_window());
    w.set_display(DisplayMode::Hidden);
    let menu = |w: &mut Win| {
        w.vcx.update(|window, _| {
            if window.find_all("popup-menu").is_empty() {
                return vec![];
            }
            window
                .within("popup-menu")
                .find_all_by_role(Role::MenuItem)
                .into_iter()
                .map(|b| b.label().unwrap_or_default().to_string())
                .collect::<Vec<_>>()
        })
    };
    let height = |w: &Win| w.ribbon.read_with(&w.vcx, |r, _| r.height());
    // The Display Options.
    w.keys(shortcut());
    w.click("ribbon-display");
    assert!(
        menu(&mut w)
            .iter()
            .any(|l| l.contains(DisplayMode::Classic.label())),
        "{:?}",
        menu(&mut w)
    );
    assert!(w.keytips().is_off());
    assert_eq!(height(&w), DisplayMode::Collapsed.height());
    w.keys("escape");
    assert!(menu(&mut w).is_empty());
    assert_eq!(height(&w), 0.0);
    assert!(w.in_document());
    // A dropdown in the Home tab's overlay.
    w.keys(shortcut());
    w.keys("h");
    assert!(w.overlay_open());
    w.click("ribbon-heading");
    assert!(
        menu(&mut w).iter().any(|l| l.contains("Heading 1")),
        "{:?}",
        menu(&mut w)
    );
    assert!(w.overlay_open());
    assert_eq!(height(&w), DisplayMode::Collapsed.height());
    // Closed, it gives the keyboard to the Document (its commands' target)
    // and leaves the overlay open, as in Collapsed mode.
    w.keys("escape");
    assert!(menu(&mut w).is_empty());
    assert!(w.in_document());
    assert!(w.overlay_open());
    assert_eq!(height(&w), DisplayMode::Collapsed.height());
}

#[gpui_kit::test]
fn the_mode_shortcut_cycles_and_the_mode_survives_a_restart(cx: &mut TestAppContext) {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("settings.conf");
    cx.update(|cx| cx.set_global(UserSettings::load(Some(path.clone()))));
    let (_d, mut w) = window(cx, "word\n");
    let mode = |w: &Win| w.ribbon.read_with(&w.vcx, |r, _| r.display());
    assert_eq!(mode(&w), DisplayMode::Compact);
    let m = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    w.keys(&format!("{m}-alt-shift-b"));
    assert_eq!(mode(&w), DisplayMode::Classic);
    w.keys(&format!("{m}-alt-shift-b"));
    assert_eq!(mode(&w), DisplayMode::Collapsed);
    // The switcher's entries run these Actions.
    w.vcx
        .update(|window, cx| window.dispatch_action(Box::new(super::RibbonClassic), cx));
    w.vcx.run_until_parked();
    assert_eq!(mode(&w), DisplayMode::Classic);
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("ribbon_display = classic"));
    // A restart: a new app reads the same file.
    let back = UserSettings::load(Some(path));
    assert_eq!(back.settings.get(super::display::SETTING), Some("classic"));
}

/// Every button on every tab has a KeyTip, and every KeyTip names a
/// button that exists, so KeyTips reach everything the Ribbon offers.
#[gpui_kit::test]
fn every_ribbon_button_has_a_keytip(cx: &mut TestAppContext) {
    let doc = "para\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    let (_d, mut w) = window(cx, doc);
    let p = doc.find("1 |").unwrap() + 1;
    w.editor.update(&mut w.vcx, |e, cx| {
        e.move_to(p, false, false);
        cx.notify();
    });
    w.vcx.run_until_parked();
    for (tab, _) in TAB_TIPS {
        w.ribbon.update(&mut w.vcx, |r, cx| r.show_tab(*tab, cx));
        w.vcx.run_until_parked();
        let ids: Vec<&str> = tips(*tab).iter().map(|t| t.0).collect();
        for id in &ids {
            assert!(
                w.ribbon.read_with(&w.vcx, |r, _| r.command(id).is_some()),
                "{tab:?}: KeyTip for unknown button {id}"
            );
        }
        let labels = w.bar_buttons();
        let n = labels.len();
        // The heading dropdown is one button for seven KeyTips, the Alert
        // dropdown one for five, the Appearance dropdown one for three.
        let want = match tab {
            RibbonTab::Home => ids.len() - 6 - 4,
            RibbonTab::View => ids.len() - 2,
            _ => ids.len(),
        };
        assert_eq!(n, want, "{tab:?}: {labels:?}");
    }
}

/// The `alt` binding takes Alt's release, which then never reaches
/// `watch_alt`: Alt must not stay down for the Ribbon, or a later change of
/// window focus spoils the next lone Alt.
#[gpui_kit::test]
fn a_lone_alt_works_after_the_window_is_reactivated(cx: &mut TestAppContext) {
    if cfg!(target_os = "macos") {
        return;
    }
    let (_d, mut w) = window(cx, "word\n");
    w.vcx.update(|window, _| window.activate_window());
    w.vcx.run_until_parked();
    w.lone_alt();
    w.lone_alt();
    assert!(w.keytips().is_off());
    w.vcx.deactivate_window();
    w.vcx.update(|window, _| window.activate_window());
    w.vcx.run_until_parked();
    w.lone_alt();
    assert_eq!(w.keytips(), KeyTips::Tabs(String::new()));
}

/// A tab header's button keeps the keyboard where it is, so the Ribbon's
/// blur does not end KeyTips: the click does, and the keyboard goes back
/// to the Document.
#[gpui_kit::test]
fn clicking_a_tab_header_ends_keytips(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    w.set_display(DisplayMode::Collapsed);
    w.keys(shortcut());
    w.keys("h");
    assert!(w.overlay_open());
    assert_eq!(w.keytips(), KeyTips::Commands(String::new()));
    w.click("ribbon-tab-Home");
    assert!(!w.overlay_open());
    assert!(w.keytips().is_off());
    assert!(w.in_document());
    // Another tab's header opens its overlay, without KeyTips.
    w.keys(shortcut());
    w.keys("h");
    w.click("ribbon-tab-Insert");
    assert!(w.keytips().is_off());
    assert!(w.overlay_open());
    w.keys("escape");
    assert!(w.in_document());
    // Compact mode too.
    w.set_display(DisplayMode::Compact);
    w.keys(shortcut());
    w.click("ribbon-tab-View");
    assert!(w.keytips().is_off());
    w.keys("x");
    assert!(w.text().contains('x'));
}

/// The Critter's About runs as the Ribbon's commands do: it ends KeyTips
/// and closes the Collapsed overlay behind the dialog.
#[gpui_kit::test]
fn about_ends_keytips_and_closes_the_overlay(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::test::TestQueryExt as _;
    let (_d, mut w) = window(cx, "word\n");
    w.set_display(DisplayMode::Collapsed);
    w.keys(shortcut());
    w.keys("h");
    assert!(w.overlay_open());
    assert_eq!(w.keytips(), KeyTips::Commands(String::new()));
    let about = w
        .vcx
        .update(|window, _| window.find_by_label("About MarkAround"));
    w.vcx
        .simulate_click(about.bounds().center(), Modifiers::none());
    w.vcx.run_until_parked();
    assert!(w.vcx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(!w.overlay_open());
    assert!(w.keytips().is_off());
    // The Editor did not take the keyboard back from the dialog.
    w.keys("escape");
    assert!(!w.vcx.update(|window, cx| window.has_active_dialog(cx)));
}

/// A Display Mode change ends KeyTips (their badges may not be shown in
/// the new mode) and gives the keyboard back.
#[gpui_kit::test]
fn a_display_mode_change_ends_keytips(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    w.keys(shortcut());
    w.keys("h");
    assert_eq!(w.keytips(), KeyTips::Commands(String::new()));
    w.set_display(DisplayMode::Collapsed);
    assert!(w.keytips().is_off());
    assert!(w.in_document());
    w.keys("x");
    assert!(w.text().contains('x'));
}

/// Leaving Collapsed mode with its overlay open closes it and gives the
/// keyboard back to the Document.
#[gpui_kit::test]
fn leaving_collapsed_mode_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    w.set_display(DisplayMode::Collapsed);
    w.click("ribbon-tab-Home");
    assert!(w.overlay_open());
    assert!(w.ribbon_has_keyboard());
    w.set_display(DisplayMode::Classic);
    assert!(!w.overlay_open());
    assert!(w.in_document());
    w.keys("x");
    assert!(w.text().contains('x'));
}

/// Table Tools going away under a half-typed KeyTip forgets it: it would
/// start no badge on the Home tab.
#[gpui_kit::test]
fn a_tab_change_forgets_a_half_typed_keytip(cx: &mut TestAppContext) {
    let doc = "para\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    let (_d, mut w) = window(cx, doc);
    let p = doc.find("1 |").unwrap() + 1;
    w.editor.update(&mut w.vcx, |e, cx| {
        e.move_to(p, false, false);
        cx.notify();
    });
    w.vcx.run_until_parked();
    w.keys(shortcut());
    w.keys("j t r");
    assert_eq!(w.keytips(), KeyTips::Commands("R".into()));
    w.editor.update(&mut w.vcx, |e, cx| {
        e.move_to(0, false, false);
        cx.notify();
    });
    w.vcx.run_until_parked();
    assert_eq!(w.ribbon.read_with(&w.vcx, |r, _| r.tab()), RibbonTab::Home);
    assert_eq!(w.keytips(), KeyTips::Commands(String::new()));
    assert!(w.badge("B"));
    // A typed `J` with Table Tools gone is forgotten too.
    w.keys("escape escape");
    assert!(w.keytips().is_off());
    let caret = |w: &mut Win, p: usize| {
        w.editor.update(&mut w.vcx, |e, cx| {
            e.move_to(p, false, false);
            cx.notify();
        });
        w.vcx.run_until_parked();
    };
    caret(&mut w, p);
    w.keys(shortcut());
    w.keys("j");
    assert_eq!(w.keytips(), KeyTips::Tabs("J".into()));
    caret(&mut w, 0);
    assert_eq!(w.keytips(), KeyTips::Tabs(String::new()));
    assert!(w.badge("H"));
}

/// KeyTips do not take the keyboard from the Command Palette, nor from
/// the code block's language list or the grid picker.
#[gpui_kit::test]
fn no_keytips_while_a_modal_or_picker_has_the_keyboard(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    w.vcx.update(|window, _| window.activate_window());
    w.vcx
        .update(|window, cx| window.dispatch_action(Box::new(crate::overlay::CommandPalette), cx));
    w.vcx.run_until_parked();
    assert!(!w.in_document(), "the palette has the keyboard");
    let mut triggers = vec![shortcut()];
    if !cfg!(target_os = "macos") {
        triggers.push("alt");
    }
    for t in &triggers {
        w.press(t);
        assert!(w.keytips().is_off(), "{t} with the palette open");
        assert!(!w.ribbon_has_keyboard());
    }
    w.keys("escape");
    assert!(w.in_document());
    for lang in [true, false] {
        for t in &triggers {
            w.ribbon.update(&mut w.vcx, |r, cx| {
                r.show_tab(RibbonTab::Insert, cx);
                (r.lang_open, r.picker_open) = (lang, !lang);
                cx.notify();
            });
            w.vcx.run_until_parked();
            w.press(t);
            assert!(w.keytips().is_off(), "{t}, lang_open {lang}");
        }
    }
}

/// A click in the Document closes the Collapsed overlay and gives the
/// Document the keyboard, not where it was before the overlay; but the
/// click is spent on closing it: the caret does not move and nothing is
/// selected. The next click is the Document's.
#[gpui_kit::test]
fn a_click_that_closes_the_overlay_only_closes_it(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n\nmore words here\n");
    w.editor
        .update(&mut w.vcx, |e, _| e.move_to(2, false, false));
    w.set_display(DisplayMode::Collapsed);
    w.click("ribbon-tab-Home");
    assert!(w.overlay_open());
    // As if the overlay had been opened from elsewhere (the file tree).
    w.vcx.update(|_, cx| {
        let elsewhere = cx.focus_handle();
        w.ribbon.update(cx, |r, _| r.prev_focus = Some(elsewhere));
    });
    let caret = |w: &mut Win| {
        w.editor
            .read_with(&w.vcx, |e, _| (e.view.anchor, e.view.caret))
    };
    let tab = w.vcx.debug_bounds("ribbon-tab-Home").unwrap();
    let doc = gpui_kit::point(tab.center().x, tab.center().y + gpui_kit::px(300.));
    w.vcx.simulate_click(doc, Modifiers::none());
    w.vcx.run_until_parked();
    assert!(!w.overlay_open());
    assert!(w.in_document());
    assert_eq!(
        caret(&mut w),
        (2, 2),
        "the click did not reach the Document"
    );
    // A drag that starts with the closing click selects nothing either.
    w.click("ribbon-tab-Home");
    let from = gpui_kit::point(
        tab.center().x + gpui_kit::px(40.),
        tab.center().y + gpui_kit::px(300.),
    );
    w.vcx
        .simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    w.vcx
        .simulate_mouse_move(doc, MouseButton::Left, Modifiers::none());
    w.vcx
        .simulate_mouse_up(doc, MouseButton::Left, Modifiers::none());
    w.vcx.run_until_parked();
    assert!(!w.overlay_open());
    assert_eq!(caret(&mut w), (2, 2));
    // With the overlay closed, a click places the caret.
    w.vcx.simulate_click(doc, Modifiers::none());
    w.vcx.run_until_parked();
    assert_ne!(caret(&mut w), (2, 2));
}

/// A click in the grid picker that misses its cells does not close the
/// Collapsed overlay the picker belongs to.
#[gpui_kit::test]
fn a_click_in_the_grid_picker_keeps_the_overlay(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    w.set_display(DisplayMode::Collapsed);
    w.click("ribbon-tab-Insert");
    w.click("insert-table");
    assert!(w.ribbon.read_with(&w.vcx, |r, _| r.picker_open));
    let cell = w.vcx.debug_bounds("picker-1x1").expect("the grid");
    // Just left of the first cell: the picker's padding.
    let pad = gpui_kit::point(cell.left() - gpui_kit::px(2.), cell.center().y);
    w.vcx.simulate_click(pad, Modifiers::none());
    w.vcx.run_until_parked();
    assert!(w.overlay_open());
}

/// An empty KeyTips shortcut in the settings is the default, not a
/// binding of no keys.
#[gpui_kit::test]
fn an_empty_keytips_shortcut_is_the_default(cx: &mut TestAppContext) {
    let mut u = UserSettings::load(None);
    u.settings = crate::settings::Settings::parse("keytips_shortcut =\n");
    cx.update(|cx| cx.set_global(u));
    let (_d, mut w) = window(cx, "word\n");
    w.keys(shortcut());
    assert_eq!(w.keytips(), KeyTips::Tabs(String::new()));
}

/// KeyTips' Split Right (and the button, through the same dispatch) leaves
/// the keyboard in the new pane, not in the view it was run from.
#[gpui_kit::test]
fn split_right_from_keytips_focuses_the_new_pane(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    let first = w.editor.read_with(&w.vcx, |e, _| e.view_id());
    w.keys(shortcut());
    w.keys("w p r");
    assert!(w.keytips().is_off());
    let (resident, views) = w
        .editor
        .read_with(&w.vcx, |e, _| (e.view_id(), e.view_count()));
    assert_eq!(views, 2);
    assert_ne!(resident, first, "the new pane's view is resident");
    assert!(w.in_document(), "and has the keyboard");
}

/// The Ribbon's File Tree with a Document open runs on the Workspace while
/// the Ribbon dispatches it: the Workspace must not update the Ribbon then.
#[gpui_kit::test]
fn the_file_tree_from_keytips_hides_and_shows_the_tree(cx: &mut TestAppContext) {
    let (_d, mut w) = open(cx, "word\n", true);
    let tree = |w: &Win| w.ribbon.read_with(&w.vcx, |r, _| r.view_state().3);
    assert_eq!(tree(&w), Some(true));
    w.keys(shortcut());
    w.keys("w t");
    assert!(w.keytips().is_off());
    assert_eq!(tree(&w), Some(false));
    assert!(w.in_document());
    w.keys(shortcut());
    w.keys("w t");
    assert_eq!(tree(&w), Some(true));
}

/// Compact's Code Block and Alert buttons are icon-only with a caret: wide
/// enough for both, so the caret does not spill over the next button.
#[gpui_kit::test]
fn the_code_block_button_has_room_for_its_caret(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    w.click("ribbon-tab-Insert");
    let b = w
        .vcx
        .debug_bounds("insert-code-block")
        .expect("the Code Block button");
    assert!(
        b.size.width >= b.size.height + gpui_kit::px(10.),
        "no room for the caret: {b:?}"
    );
    w.click("ribbon-tab-Home");
    let b = w.vcx.debug_bounds("ribbon-alert").expect("the Alert menu");
    assert!(
        b.size.width >= b.size.height + gpui_kit::px(10.),
        "no room for the caret: {b:?}"
    );
}

/// Classic's buttons and captions sit inside its body, below the border
/// under the tab strip, with room above them, on every tab, the pressed
/// View Mode button included.
#[gpui_kit::test]
fn classic_buttons_stay_inside_the_body(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    w.set_display(DisplayMode::Classic);
    for tab in ["ribbon-tab-Home", "ribbon-tab-Insert", "ribbon-tab-View"] {
        w.click(tab);
        let body = w.vcx.debug_bounds("classic-body").expect("the body");
        let buttons = w.vcx.update(|window, _| {
            window
                .within("ribbon-tab")
                .find_all_by_role(Role::Button)
                .into_iter()
                .map(|b| (b.label().unwrap_or_default().to_string(), b.bounds()))
                .collect::<Vec<_>>()
        });
        assert!(!buttons.is_empty());
        for (label, b) in buttons {
            assert!(
                b.top() >= body.top() + gpui_kit::px(4.),
                "{tab}: {label} reaches the border: {b:?} in {body:?}"
            );
            assert!(b.bottom() <= body.bottom(), "{tab}: {label}: {b:?}");
        }
    }
}

/// KeyTip badges hang below their tab or button, overlapping only its
/// bottom edge, so they do not hide its name or icon.
#[gpui_kit::test]
fn keytip_badges_leave_labels_clear(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "word\n");
    let clear = |w: &mut Win, owner: &'static str, keys: &'static str| {
        let el = w.vcx.debug_bounds(owner).expect(owner);
        let badge = w
            .vcx
            .debug_bounds(format!("keytip-{keys}").leak())
            .expect(keys);
        assert!(
            badge.top() >= el.bottom() - gpui_kit::px(4.),
            "{keys} covers {owner}: {badge:?} on {el:?}"
        );
    };
    w.press(shortcut());
    clear(&mut w, "ribbon-tab-Home", "H");
    clear(&mut w, "ribbon-tab-Insert", "N");
    w.keys("h");
    clear(&mut w, "face-Bold", "B");
}

/// The View tab's Appearance KeyTips (W, then A and S, L or D) run the
/// same Actions as its menu and the Command Palette: the choice is saved,
/// drawn at once, and survives a restart. A pick wins over the system's
/// Appearance; System follows it again.
#[gpui_kit::test]
fn appearance_keytips_choose_and_save_the_appearance(cx: &mut TestAppContext) {
    use crate::appearance::{self, Appearance, AppearanceSetting};
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("settings.conf");
    cx.update(|cx| cx.set_global(UserSettings::load(Some(path.clone()))));
    let (_d, mut w) = window(cx, "word\n");
    let dark = |w: &mut Win| {
        w.vcx
            .update(|_, cx| gpui_kit::component::Theme::global(cx).is_dark())
    };
    // The test window is Light.
    assert_eq!(appearance::appearance(), Appearance::Light);
    w.keys(shortcut());
    w.keys("w");
    assert!(w.badge("A"));
    w.keys("a");
    assert!(w.badge("S L D"));
    w.keys("d");
    assert!(w.keytips().is_off());
    assert_eq!(appearance::appearance(), Appearance::Dark);
    assert!(dark(&mut w));
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("appearance = dark"));
    // The Action, as the menu and the Command Palette run it.
    w.vcx
        .update(|window, cx| window.dispatch_action(AppearanceSetting::System.action(), cx));
    w.vcx.run_until_parked();
    assert_eq!(appearance::appearance(), Appearance::Light);
    assert!(!dark(&mut w));
    w.keys(shortcut());
    w.keys("w a l");
    let back = UserSettings::load(Some(path));
    assert_eq!(back.settings.get(appearance::SETTING), Some("light"));
}

/// Picking an Appearance from the View tab's dropdown in the Collapsed
/// overlay, or in the Hidden Ribbon's, closes the overlay (the Hidden
/// Ribbon hides again) and gives the Document the keyboard, as any
/// command run from the overlay does: with the keyboard too, where no
/// click away closes it.
#[gpui_kit::test]
fn an_appearance_picked_from_the_overlay_closes_it(cx: &mut TestAppContext) {
    use crate::appearance::{self, Appearance};
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("settings.conf");
    cx.update(|cx| cx.set_global(UserSettings::load(Some(path))));
    let (_d, mut w) = window(cx, "word\n");
    w.vcx.update(|window, _| window.activate_window());
    let selected = |w: &mut Win| {
        w.vcx.update(|window, _| {
            window
                .within("popup-menu")
                .find_all_by_role(Role::MenuItem)
                .into_iter()
                .find(|b| b.selected() == Some(true))
                .and_then(|b| b.label().map(str::to_string))
        })
    };
    // Open the dropdown and pick `label` with the arrow keys and Enter.
    let pick = |w: &mut Win, label: &str| {
        w.click("ribbon-appearance");
        for _ in 0..4 {
            if selected(w).as_deref() == Some(label) {
                break;
            }
            w.keys("down");
        }
        assert_eq!(selected(w).as_deref(), Some(label));
        w.keys("enter");
    };
    let height = |w: &Win| w.ribbon.read_with(&w.vcx, |r, _| r.height());
    // Collapsed: the View tab's overlay.
    w.set_display(DisplayMode::Collapsed);
    w.click("ribbon-tab-View");
    assert!(w.overlay_open());
    pick(&mut w, "Dark");
    assert_eq!(appearance::appearance(), Appearance::Dark);
    assert!(!w.overlay_open());
    assert!(w.in_document());
    // Hidden: KeyTips show it; the pick hides it again.
    w.set_display(DisplayMode::Hidden);
    w.keys(shortcut());
    w.keys("w");
    assert!(w.overlay_open());
    pick(&mut w, "Light");
    assert_eq!(appearance::appearance(), Appearance::Light);
    assert!(!w.overlay_open());
    assert_eq!(height(&w), 0.0);
    assert!(w.in_document());
}

/// In a window too narrow for the open tab's commands a button at their
/// end opens them all over the Document, and so do KeyTips.
#[gpui_kit::test]
fn a_narrow_ribbon_opens_what_does_not_fit(cx: &mut TestAppContext) {
    use gpui_kit::{px, size};
    for mode in [DisplayMode::Compact, DisplayMode::Classic] {
        let (_d, mut w) = window(cx, "word\n");
        w.editor
            .update(&mut w.vcx, |e, _| e.move_to(2, false, false));
        w.vcx.simulate_resize(size(px(1200.), px(500.)));
        w.set_display(mode);
        // By position, which wrapping changes: compared in any order.
        let names = |w: &mut Win| {
            let mut names = w.bar_buttons();
            names.sort();
            names
        };
        let commands = names(&mut w);
        assert!(w.vcx.debug_bounds("ribbon-more").is_none(), "all fit");
        w.vcx.simulate_resize(size(px(480.), px(500.)));
        w.vcx.run_until_parked();
        let more = w.vcx.debug_bounds("ribbon-more").expect("the button");
        let switcher = w.vcx.debug_bounds("ribbon-display").expect("the switcher");
        assert!(more.right() <= px(480.) && switcher.right() <= px(480.));
        assert!(!more.intersects(&switcher), "{more:?} {switcher:?}");
        w.click("ribbon-more");
        assert!(w.overlay_open());
        assert_eq!(names(&mut w), commands);
        let all = w.vcx.update(|window, _| {
            window
                .within("ribbon-tab")
                .find_all_by_role(Role::Button)
                .into_iter()
                .map(|b| b.bounds())
                .collect::<Vec<_>>()
        });
        for b in all {
            assert!(
                b.left() >= px(0.) && b.right() <= px(480.),
                "{mode:?} {b:?}"
            );
        }
        // The button closes it again, with the keyboard in the Document.
        w.click("ribbon-more");
        assert!(!w.overlay_open() && w.in_document());
        // KeyTips: every command has its badge, and runs.
        w.keys(shortcut());
        w.keys("h");
        assert!(w.overlay_open());
        assert!(w.badge("B") && w.badge("0–6"));
        w.keys("b");
        assert_eq!(w.text(), "**word**\n");
        assert!(!w.overlay_open() && w.in_document());
        // With room again the button goes.
        w.vcx.simulate_resize(size(px(1200.), px(500.)));
        w.vcx.run_until_parked();
        assert!(w.vcx.debug_bounds("ribbon-more").is_none());
    }
}

/// The Home tab's Alert: its KeyTips (H, then L and a kind) and its
/// Actions make the caret's paragraph an alert, change its kind, and make
/// it a quote again, each one undo step, with the Document's line endings.
#[gpui_kit::test]
fn alert_keytips_make_change_and_remove_an_alert(cx: &mut TestAppContext) {
    let (_d, mut w) = window(cx, "one\r\ntwo\r\n");
    let text = |w: &mut Win| w.editor.read_with(&w.vcx, |e, _| e.buffer.text());
    w.keys(shortcut());
    w.keys("h");
    assert!(w.badge("L"));
    w.keys("l");
    assert!(w.badge("N T I W C"));
    w.keys("w");
    assert!(w.keytips().is_off());
    assert_eq!(text(&mut w), "> [!WARNING]\r\n> one\r\ntwo\r\n");
    let run = |w: &mut Win, kind| {
        w.vcx.update(|window, cx| {
            window.dispatch_action(crate::ribbon::alert_action(kind), cx);
        });
        w.vcx.run_until_parked();
    };
    run(&mut w, super::Alert::Note);
    assert_eq!(text(&mut w), "> [!NOTE]\r\n> one\r\ntwo\r\n");
    run(&mut w, super::Alert::Note);
    assert_eq!(text(&mut w), "> one\r\ntwo\r\n");
    for want in ["> [!NOTE]\r\n> one", "> [!WARNING]\r\n> one", "one"] {
        w.vcx
            .update(|window, cx| window.dispatch_action(Box::new(crate::edit::Undo), cx));
        w.vcx.run_until_parked();
        assert_eq!(text(&mut w), format!("{want}\r\ntwo\r\n"));
    }
}

/// Alert is off where it would break the Document: in a table cell and in
/// a code block; neither its button nor its Action does anything there.
#[gpui_kit::test]
fn alert_is_off_in_a_table_and_in_code(cx: &mut TestAppContext) {
    let doc = "p\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```\ncode\n```\n";
    let (_d, mut w) = window(cx, doc);
    for (at, on) in [("p", true), ("1 |", false), ("code", false)] {
        let p = doc.find(at).unwrap() + 1;
        w.editor.update(&mut w.vcx, |e, cx| {
            e.move_to(p, false, false);
            cx.notify();
        });
        w.vcx.run_until_parked();
        assert_eq!(
            w.ribbon.read_with(&w.vcx, |r, _| r.alert_enabled()),
            on,
            "{at}"
        );
        if !on {
            w.editor
                .update(&mut w.vcx, |e, _| e.run_alert(super::Alert::Tip));
            assert_eq!(w.editor.read_with(&w.vcx, |e, _| e.buffer.text()), doc);
        }
    }
}
