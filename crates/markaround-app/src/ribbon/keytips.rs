//! KeyTips (PRD 4.5): key badges for using the Ribbon without a mouse.
//!
//! Pressing and releasing Alt alone (Windows and Linux), or the KeyTips
//! shortcut (any platform; on macOS Alt is Option, which types
//! characters), shows a badge on each tab header. Typing a tab's keys
//! opens it (in Collapsed mode, as its overlay) and shows a badge on each
//! of its commands; typing a command's keys runs it, through the same
//! Action as its button, shortcut and Command Palette entry. A key that
//! starts a two-letter KeyTip narrows the badges to those it starts.
//! Escape steps back one level, and from the tabs closes. F opens the
//! File menu (`file_menu.rs`) where the Ribbon has one. A disabled
//! command's badge is dimmed and its keys do nothing.
//!
//! The keys come from the tables below, so they stay the same from one
//! release to the next; each tab's are unique and prefix-free
//! (`keytips_are_unique_and_prefix_free_per_tab`).
//!
//! While KeyTips show, the keyboard is on the Ribbon (`Ribbon::focus`):
//! letters go to it, not into the Document. Any click moves focus away
//! and ends them.
//!
//! A lone Alt is GPUI's: it reports a press and release of one modifier
//! with no key in between as the keystroke `alt`. A mouse click in
//! between does not count as input there, so the Workspace tells the
//! Ribbon (`watch_alt`), and the press is ignored. So is one made while
//! an IME is composing, or while the window lost or gained focus (Alt+Tab
//! away and back).
//!
//! Neither the shortcut nor Alt shows KeyTips while the Quick Switcher or
//! Command Palette is open, or the code block's language list or the grid
//! picker: the keyboard is theirs.

use super::*;
use gpui_kit::component::Sizable as _;

/// The tabs' KeyTips. Table Tools (a Contextual Tab) takes two letters,
/// as Office's contextual tabs do.
pub(crate) const TAB_TIPS: &[(RibbonTab, &str)] = &[
    (RibbonTab::Home, "H"),
    (RibbonTab::Insert, "N"),
    (RibbonTab::View, "W"),
    (RibbonTab::Table, "JT"),
];

/// The Home tab's KeyTips, by button id. The heading dropdown's levels are
/// their digits, as with their shortcuts (Cmd/Ctrl+0 to 6).
const HOME_TIPS: &[(&str, &str)] = &[
    ("bold", "B"),
    ("italic", "I"),
    ("strike", "S"),
    ("code", "C"),
    ("clear", "E"),
    ("heading-0", "0"),
    ("heading-1", "1"),
    ("heading-2", "2"),
    ("heading-3", "3"),
    ("heading-4", "4"),
    ("heading-5", "5"),
    ("heading-6", "6"),
    ("quote", "Q"),
    ("alert-note", "LN"),
    ("alert-tip", "LT"),
    ("alert-important", "LI"),
    ("alert-warning", "LW"),
    ("alert-caution", "LC"),
    ("bullets", "U"),
    ("numbers", "N"),
    ("tasks", "T"),
    ("outdent", "AO"),
    ("indent", "AI"),
];

const INSERT_TIPS: &[(&str, &str)] = &[
    ("insert-table", "T"),
    ("csv-to-table", "V"),
    ("insert-link", "L"),
    ("insert-image", "P"),
    ("insert-rule", "R"),
    ("insert-code-block", "C"),
    ("insert-diagram", "D"),
    ("insert-math-block", "M"),
    ("insert-inline-math", "E"),
    ("insert-footnote", "F"),
];

const VIEW_TIPS: &[(&str, &str)] = &[
    ("mode-live", "L"),
    ("mode-source", "S"),
    ("mode-reading", "R"),
    ("file-tree", "T"),
    ("outline", "O"),
    ("focus-mode", "F"),
    ("split-right", "PR"),
    ("split-down", "PD"),
    ("close-split", "PC"),
    ("appearance-system", "AS"),
    ("appearance-light", "AL"),
    ("appearance-dark", "AD"),
];

const TABLE_TIPS: &[(&str, &str)] = &[
    ("row-above", "RA"),
    ("row-below", "RB"),
    ("row-delete", "RD"),
    ("col-left", "CL"),
    ("col-right", "CR"),
    ("col-delete", "CD"),
    ("align-left", "AL"),
    ("align-center", "AC"),
    ("align-right", "AR"),
    ("sort-up", "SA"),
    ("sort-down", "SD"),
    ("table-delete", "DT"),
];

/// A tab's command KeyTips: (button id, keys).
pub(crate) fn tips(tab: RibbonTab) -> &'static [(&'static str, &'static str)] {
    match tab {
        RibbonTab::Home => HOME_TIPS,
        RibbonTab::Insert => INSERT_TIPS,
        RibbonTab::View => VIEW_TIPS,
        RibbonTab::Table => TABLE_TIPS,
    }
}

/// The heading dropdown's badge: its levels' digits.
const HEADING_BADGE: &str = "0–6";

/// The Appearance dropdown's KeyTips (`VIEW_TIPS`) start with this key;
/// once it is typed its badge shows the second keys.
const APPEARANCE_TIP: &str = "A";
const APPEARANCE_BADGE: &str = "S L D";

/// The Alert dropdown's KeyTips (`HOME_TIPS`), the same way.
const ALERT_TIP: &str = "L";
const ALERT_BADGE: &str = "N T I W C";

/// Where KeyTips are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum KeyTips {
    #[default]
    Off,
    /// On the tab headers, with the keys typed so far.
    Tabs(String),
    /// On the open tab's commands, with the keys typed so far.
    Commands(String),
}

impl KeyTips {
    pub(crate) fn is_off(&self) -> bool {
        *self == KeyTips::Off
    }

    fn typed(&self) -> &str {
        match self {
            KeyTips::Off => "",
            KeyTips::Tabs(t) | KeyTips::Commands(t) => t,
        }
    }
}

/// What a KeyTip runs: its button's Action (`None` for the View Mode
/// already shown, whose button does nothing), and whether the button is
/// on.
pub(crate) struct Target {
    pub(crate) action: Option<Box<dyn Action>>,
    pub(crate) enabled: bool,
}

fn target(action: Box<dyn Action>, enabled: bool) -> Target {
    Target {
        action: Some(action),
        enabled,
    }
}

impl Ribbon {
    /// What the button `id` runs, and whether it is on, exactly as the
    /// button decides. `None` for an id no button has.
    pub(crate) fn command(&self, id: &str) -> Option<Target> {
        let on = self.enabled;
        if let Some(b) = FONT_BUTTONS
            .iter()
            .chain(PARAGRAPH_BUTTONS)
            .find(|b| b.id == id)
        {
            return Some(target((b.action)(), self.home_enabled(b)));
        }
        if let Some(level) = id.strip_prefix("heading-").and_then(|l| l.parse().ok()) {
            if HEADING_LEVELS.contains(&level) {
                return Some(target(heading_action(level), self.heading_enabled()));
            }
        }
        if let Some(kind) = id.strip_prefix("alert-") {
            let kind = Alert::ALL
                .into_iter()
                .find(|k| k.keyword().eq_ignore_ascii_case(kind))?;
            return Some(target(alert_action(kind), self.alert_enabled()));
        }
        if let Some(b) = TABLE_GROUPS
            .iter()
            .flat_map(|g| g.2.iter())
            .find(|b| b.id == id)
        {
            let enabled = on && self.table.is_some_and(|t| (b.enabled)(&t));
            return Some(target((b.action)(), enabled));
        }
        if let Some(b) = INSERT_GROUPS
            .iter()
            .flat_map(|g| g.2.iter())
            .find(|b| b.id == id)
        {
            return Some(target((b.action)(), on));
        }
        if let Some((_, _, _, mode)) = VIEW_MODES.iter().find(|m| m.0 == id) {
            return Some(Target {
                action: (*mode != self.mode).then(|| mode_action(self.mode, *mode)),
                enabled: self.has_editor,
            });
        }
        Some(match id {
            "insert-table" => target(Box::new(InsertTable), on),
            "insert-code-block" => target(Box::new(InsertCodeBlock), on),
            "insert-diagram" => target(Box::new(InsertDiagram), on),
            _ if id == CSV_TO_TABLE.id => target((CSV_TO_TABLE.action)(), on && self.convertible),
            "file-tree" => target(Box::new(ToggleFileTree), self.tree.is_some()),
            "outline" => target(Box::new(ToggleOutline), self.has_editor),
            "focus-mode" => target(Box::new(ToggleFocusMode), self.has_editor),
            "split-right" | "split-down" => target(pane_action(id), self.has_editor),
            "close-split" => target(pane_action(id), self.split),
            "appearance-system" => target(AppearanceSetting::System.action(), true),
            "appearance-light" => target(AppearanceSetting::Light.action(), true),
            "appearance-dark" => target(AppearanceSetting::Dark.action(), true),
            _ => return None,
        })
    }

    /// The heading dropdown is on: headings are block commands, not in a
    /// table cell.
    pub(crate) fn heading_enabled(&self) -> bool {
        self.enabled && self.table.is_none()
    }

    /// The Alert dropdown is on: not in a table cell, like the other block
    /// commands, nor in a code block, whose text an alert would break up
    /// (`Editor::run_alert`).
    pub(crate) fn alert_enabled(&self) -> bool {
        self.enabled && self.table.is_none() && !self.flags.contains(F::CODE_BLOCK)
    }

    #[cfg(test)]
    pub(crate) fn keytips(&self) -> &KeyTips {
        &self.keytips
    }

    /// The tabs a KeyTip can open now: Table Tools only in a table.
    fn tab_tips(&self) -> impl Iterator<Item = (RibbonTab, &'static str)> + '_ {
        TAB_TIPS
            .iter()
            .copied()
            .filter(|(t, _)| *t != RibbonTab::Table || self.table.is_some())
    }

    /// Show KeyTips, or hide them if they show (Alt again, or the
    /// shortcut). Not while an IME is composing in the Document, nor while
    /// the code block's language list, the grid picker or the File menu is
    /// open: the keyboard is theirs (the language field takes IME input
    /// too).
    pub(crate) fn toggle_keytips(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.keytips.is_off() {
            self.keytips_off(true, window, cx);
            return;
        }
        if self.lang_open || self.diagram_open || self.picker_open || self.file_menu_open() {
            return;
        }
        let composing = self
            .editor
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .is_some_and(|e| e.read(cx).view.marked.is_some());
        if composing {
            return;
        }
        self.keytips = KeyTips::Tabs(String::new());
        self.focus_ribbon(window, cx);
        self.announce("KeyTips on", cx);
        cx.notify();
    }

    /// A lone Alt press and release. Ignored after a click with Alt held,
    /// when the window lost or gained focus meanwhile (Alt+Tab away and
    /// back), and while `modal` (the Quick Switcher or Command Palette)
    /// has the keyboard.
    pub(crate) fn lone_alt(&mut self, modal: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Alt is up: GPUI does not pass on the release a binding took, so
        // `watch_alt` never sees it.
        self.alt_down = false;
        if std::mem::take(&mut self.alt_spoiled) || modal {
            return;
        }
        self.toggle_keytips(window, cx);
    }

    /// The window was activated or deactivated. Alt held across the
    /// change is Alt+Tab, not a lone Alt; and a release made in another
    /// window never reaches this one, so Alt is down only if it is now.
    pub(crate) fn activation_changed(&mut self, window: &Window) {
        let held = window.is_window_active() && window.modifiers().alt;
        if self.alt_down || held {
            self.alt_spoiled = true;
        }
        self.alt_down = held;
    }

    /// The typed part of a KeyTip is forgotten: the tab it was typed on
    /// changed under it (a tab shown, Table Tools gone), so it may start
    /// no badge there.
    pub(crate) fn clear_keytip_prefix(&mut self) {
        match &mut self.keytips {
            KeyTips::Off => {}
            KeyTips::Tabs(t) | KeyTips::Commands(t) => t.clear(),
        }
    }

    /// Hide KeyTips (and the Collapsed overlay they opened). `refocus`:
    /// give the keyboard back to where it was.
    pub(crate) fn keytips_off(
        &mut self,
        refocus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.keytips.is_off() {
            return;
        }
        self.keytips = KeyTips::Off;
        self.close_overlay(false, window, cx);
        if refocus {
            self.restore_focus(window, cx);
        }
        self.announce("KeyTips off", cx);
        cx.notify();
    }

    /// Escape: back one level (clearing a half-typed KeyTip first), or
    /// close the Collapsed overlay. With nothing to close, Escape goes on.
    pub(crate) fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.keytips {
            KeyTips::Tabs(t) | KeyTips::Commands(t) if !t.is_empty() => {
                self.keytips = match self.keytips {
                    KeyTips::Tabs(_) => KeyTips::Tabs(String::new()),
                    _ => KeyTips::Commands(String::new()),
                };
            }
            KeyTips::Commands(_) => {
                self.keytips = KeyTips::Tabs(String::new());
                self.close_overlay(false, window, cx);
            }
            KeyTips::Tabs(_) => self.keytips_off(true, window, cx),
            KeyTips::Off if self.overlay => self.close_overlay(true, window, cx),
            KeyTips::Off => {
                cx.propagate();
                return;
            }
        }
        cx.notify();
    }

    /// A key down on the Ribbon: a letter or digit is a KeyTip's.
    pub(crate) fn keytip_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.keytips.is_off() {
            return;
        }
        let k = &ev.keystroke;
        let m = k.modifiers;
        if m.control || m.alt || m.platform || m.function {
            return;
        }
        let mut chars = k.key.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return;
        };
        if !c.is_ascii_alphanumeric() {
            return;
        }
        cx.stop_propagation();
        self.type_keytip(c.to_ascii_uppercase(), window, cx);
    }

    /// One more key of a KeyTip: open the tab or run the command it
    /// completes, or narrow the badges to the KeyTips it starts. A key no
    /// KeyTip starts with does nothing.
    pub(crate) fn type_keytip(&mut self, c: char, window: &mut Window, cx: &mut Context<Self>) {
        let mut typed = self.keytips.typed().to_string();
        typed.push(c);
        match self.keytips {
            KeyTips::Off => {}
            KeyTips::Tabs(_) => {
                if super::file_menu::shown() && typed == super::file_menu::FILE_TIP {
                    self.open_file_menu(window, cx);
                    return;
                }
                let tips: Vec<_> = self.tab_tips().collect();
                if let Some((tab, _)) = tips.iter().find(|(_, k)| *k == typed) {
                    self.keytips = KeyTips::Commands(String::new());
                    // A tab that turns out not to fit opens as an overlay
                    // once drawn (`set_cramped`).
                    if self.display.overlays() || (self.cramped && self.tab == *tab) {
                        self.open_overlay(*tab, window, cx);
                    } else {
                        self.show_tab(*tab, cx);
                    }
                } else if tips.iter().any(|(_, k)| k.starts_with(&typed)) {
                    self.keytips = KeyTips::Tabs(typed);
                }
            }
            KeyTips::Commands(_) => {
                let tips = tips(self.tab);
                if let Some((id, _)) = tips.iter().find(|(_, k)| *k == typed) {
                    let Some(t) = self.command(id) else {
                        return;
                    };
                    if !t.enabled {
                        // Dimmed: nothing runs, and the badges stay.
                        self.keytips = KeyTips::Commands(String::new());
                        cx.notify();
                        return;
                    }
                    self.keytips = KeyTips::Off;
                    match t.action {
                        Some(a) => self.dispatch(&*a, window, cx),
                        None => {
                            self.close_overlay(false, window, cx);
                            self.restore_focus(window, cx);
                        }
                    }
                    // After the command: said at the caret it left, so a
                    // command that moves the caret does not drop it.
                    self.announce("KeyTips off", cx);
                } else if tips.iter().any(|(_, k)| k.starts_with(&typed)) {
                    self.keytips = KeyTips::Commands(typed);
                }
            }
        }
        cx.notify();
    }

    /// The keyboard goes to the Ribbon (KeyTips, the Collapsed overlay),
    /// remembering where it was.
    pub(crate) fn focus_ribbon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.focus_handle(cx);
        if !focus.is_focused(window) {
            self.prev_focus = window.focused(cx);
            window.focus(&focus, cx);
        }
    }

    /// The keyboard goes back to where it was before the Ribbon took it,
    /// or else to the active Document.
    pub(crate) fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let to = self.prev_focus.take().or_else(|| self.target.clone());
        if let Some(f) = to {
            window.focus(&f, cx);
        }
    }

    /// The keyboard is on the Ribbon, or on a field inside it.
    pub(crate) fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.focus
            .as_ref()
            .is_some_and(|f| f.contains_focused(window, cx))
    }

    pub(crate) fn focus_handle(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        self.focus.get_or_insert_with(|| cx.focus_handle()).clone()
    }

    /// Say `what` through the active Document's polite live region: the
    /// badges themselves are only seen.
    pub(crate) fn announce(&self, what: &str, cx: &mut Context<Self>) {
        if let Some(e) = self.editor.as_ref().and_then(WeakEntity::upgrade) {
            e.update(cx, |e, cx| {
                e.view.a11y_notice = Some((e.view.caret, what.to_string()));
                cx.notify();
            });
        }
    }

    /// The badge for button `id` on the open tab, while KeyTips show its
    /// commands: dimmed when the button is off, hidden when the keys
    /// typed so far do not start it.
    fn command_badge(&self, id: &str) -> Option<AnyElement> {
        let KeyTips::Commands(typed) = &self.keytips else {
            return None;
        };
        if id == "heading" {
            return typed
                .is_empty()
                .then(|| badge(HEADING_BADGE, self.heading_enabled()));
        }
        if id == "appearance" {
            return match typed.as_str() {
                "" => Some(badge(APPEARANCE_TIP, true)),
                APPEARANCE_TIP => Some(badge(APPEARANCE_BADGE, true)),
                _ => None,
            };
        }
        if id == "alert" {
            return match typed.as_str() {
                "" => Some(badge(ALERT_TIP, self.alert_enabled())),
                ALERT_TIP => Some(badge(ALERT_BADGE, self.alert_enabled())),
                _ => None,
            };
        }
        let (_, keys) = tips(self.tab).iter().find(|(i, _)| *i == id)?;
        if !keys.starts_with(typed.as_str()) {
            return None;
        }
        let on = self.command(id).is_some_and(|t| t.enabled);
        Some(badge(keys, on))
    }

    /// The File button's badge, while KeyTips show the tabs.
    pub(crate) fn file_badge(&self) -> Option<AnyElement> {
        let KeyTips::Tabs(typed) = &self.keytips else {
            return None;
        };
        let keys = super::file_menu::FILE_TIP;
        keys.starts_with(typed.as_str()).then(|| badge(keys, true))
    }

    /// The badge for tab `tab`'s header, while KeyTips show the tabs.
    pub(crate) fn tab_badge(&self, tab: RibbonTab) -> Option<AnyElement> {
        let KeyTips::Tabs(typed) = &self.keytips else {
            return None;
        };
        let (_, keys) = self.tab_tips().find(|(t, _)| *t == tab)?;
        keys.starts_with(typed.as_str()).then(|| badge(keys, true))
    }

    /// `el` with the badge for button `id`, if KeyTips show one.
    pub(crate) fn with_badge(&self, el: impl IntoElement, id: &str) -> AnyElement {
        match self.command_badge(id) {
            Some(b) => div()
                .relative()
                .flex_shrink_0()
                .child(el)
                .child(b)
                .into_any_element(),
            None => el.into_any_element(),
        }
    }

    /// Add button `b` (id `id`) to group `g`, with its badge if KeyTips
    /// show one. A badged button is wrapped, so it is sized here as the
    /// group would size it.
    pub(crate) fn put(&self, g: ToolbarGroup, b: Button, id: &str) -> ToolbarGroup {
        match self.command_badge(id) {
            Some(badge) => g.content(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(b.small())
                    .child(badge),
            ),
            None => g.child(b),
        }
    }

    /// The accessible name of the Ribbon while it has the keyboard.
    pub(crate) fn keytips_label(&self) -> String {
        match &self.keytips {
            KeyTips::Off => "Ribbon".into(),
            KeyTips::Tabs(_) => {
                let file = super::file_menu::shown()
                    .then(|| format!("{} File", super::file_menu::FILE_TIP));
                let tabs: Vec<String> = file
                    .into_iter()
                    .chain(self.tab_tips().map(|(t, k)| format!("{k} {}", tab_name(t))))
                    .collect();
                format!("KeyTips: {}", tabs.join(", "))
            }
            KeyTips::Commands(_) => format!("KeyTips for {}", tab_name(self.tab)),
        }
    }
}

pub(crate) fn tab_name(tab: RibbonTab) -> &'static str {
    match tab {
        RibbonTab::Home => "Home",
        RibbonTab::Insert => "Insert",
        RibbonTab::View => "View",
        RibbonTab::Table => "Table Tools",
    }
}

/// A key badge's height, and how much of it overlaps the bottom of its
/// element: the rest hangs below, so it leaves the element's label and
/// icon clear.
const BADGE_H: f32 = 12.0;
const BADGE_OVERLAP: f32 = 3.0;

/// A key badge: dark, hanging under its button or tab; dimmed when the
/// button is off. Deferred, so it draws over whatever is below (the
/// Ribbon's edge, the Document) instead of being clipped by the Ribbon.
fn badge(keys: &str, enabled: bool) -> AnyElement {
    let pill = div()
        .debug_selector({
            let keys = keys.to_string();
            move || format!("keytip-{keys}")
        })
        .px(px(3.))
        .rounded(px(3.))
        .bg(crate::appearance::current().badge_bg)
        .text_color(crate::appearance::current().badge_text)
        .text_size(px(10.))
        .line_height(px(BADGE_H))
        .when(!enabled, |d| d.opacity(0.4))
        .child(keys.to_string());
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(px(BADGE_OVERLAP - BADGE_H))
        .flex()
        .justify_center()
        // Above the Collapsed overlay (priority 1) it may sit in.
        .child(deferred(pill).with_priority(2))
        .into_any_element()
}

/// Watch for clicks made with Alt held, which spoil a lone Alt press, on
/// the Workspace's root element.
pub(crate) fn watch_alt<E: InteractiveElement>(el: E, ribbon: &Entity<Ribbon>) -> E {
    let (down, changed) = (ribbon.downgrade(), ribbon.downgrade());
    el.capture_any_mouse_down(move |ev, _, cx| {
        if ev.modifiers.alt {
            let _ = down.update(cx, |r, _| r.alt_spoiled = true);
        }
    })
    .on_modifiers_changed(move |ev, _, cx| {
        // A fresh press of Alt alone starts clean.
        if ev.modifiers == Modifiers::alt() {
            let _ = changed.update(cx, |r, _| {
                if !r.alt_down {
                    r.alt_spoiled = false;
                }
                r.alt_down = true;
            });
        } else if !ev.modifiers.alt {
            let _ = changed.update(cx, |r, _| r.alt_down = false);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{tips, TAB_TIPS};
    use crate::ribbon::RibbonTab;

    /// Each tab's KeyTips are unique, and none is the start of another
    /// (typing it would run it before the longer one could be typed). The
    /// tab headers' too.
    #[test]
    fn keytips_are_unique_and_prefix_free_per_tab() {
        let tabs: Vec<&str> = TAB_TIPS
            .iter()
            .map(|t| t.1)
            .chain([super::super::file_menu::FILE_TIP])
            .collect();
        let mut levels = vec![("tabs".to_string(), tabs)];
        for (tab, _) in TAB_TIPS {
            levels.push((format!("{tab:?}"), tips(*tab).iter().map(|t| t.1).collect()));
        }
        for (level, keys) in levels {
            for (i, a) in keys.iter().enumerate() {
                assert!(
                    !a.is_empty() && a.len() <= 2,
                    "{level}: {a:?} is one or two keys"
                );
                assert!(
                    a.chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()),
                    "{level}: {a:?}"
                );
                for (j, b) in keys.iter().enumerate() {
                    if i != j {
                        assert!(!b.starts_with(a), "{level}: {a:?} starts {b:?}");
                    }
                }
            }
        }
        // Every tab has KeyTips.
        for t in [
            RibbonTab::Home,
            RibbonTab::Insert,
            RibbonTab::View,
            RibbonTab::Table,
        ] {
            assert!(TAB_TIPS.iter().any(|(x, _)| *x == t));
            assert!(!tips(t).is_empty());
        }
    }
}
