//! Ribbon Display Modes (PRD 4.5): Compact (one row, the default),
//! Classic (a tab strip over full labelled groups), Collapsed (the tab
//! strip only; a tab opens its commands as an overlay over the Document,
//! which does not move) and Hidden (nothing: KeyTips show the tab strip
//! as in Collapsed mode while they are on, and the View menu, the switcher
//! and the Command Palette bring it back).
//!
//! The mode is the user's, not a window's: it lives in the per-user
//! settings file (`settings.rs`) under `ribbon_display`, and every
//! window's Ribbon follows it. The switcher at the Ribbon's right edge,
//! its shortcut and its Command Palette entries all run the same Actions.
//!
//! The Collapsed overlay closes when a command runs (`Ribbon::dispatch`,
//! or an edit made through a menu), on Escape, and on a click anywhere
//! but the overlay or the tab strip. It closes on mouse up, not down, so
//! a click in a menu or picker the overlay opened still lands. A click in
//! the Document that closes it does nothing else (`dismiss_overlay`): the
//! caret stays where it was.

use super::*;
use crate::settings;

/// The settings file's key for the mode.
pub(crate) const SETTING: &str = "ribbon_display";

/// How much of the Ribbon is shown (GLOSSARY: Ribbon Display Mode).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DisplayMode {
    #[default]
    Compact,
    Classic,
    Collapsed,
    Hidden,
}

/// The tab strip's height in Classic and Collapsed modes.
pub(crate) const STRIP_H: f32 = 32.0;
/// The labelled groups' height in Classic mode, under the tab strip: its
/// top border, [`CLASSIC_PAD_TOP`], a button, a group caption (about 18
/// px) and [`CLASSIC_PAD_BOTTOM`], with a little to spare. Any less and
/// the bar overflows, the buttons crossing the border above them.
const CLASSIC_BODY_H: f32 = 78.0;
/// Space between the Classic body's top border and its buttons, and
/// between the group captions and the Ribbon's bottom edge.
const CLASSIC_PAD_TOP: f32 = 6.0;
const CLASSIC_PAD_BOTTOM: f32 = 2.0;
/// A Classic button: its least width, and its height (an icon over a
/// caption of up to two lines).
const CLASSIC_MIN_W: f32 = 44.0;
const CLASSIC_BUTTON_H: f32 = 46.0;

impl DisplayMode {
    pub(crate) const ALL: [DisplayMode; 4] = [
        DisplayMode::Compact,
        DisplayMode::Classic,
        DisplayMode::Collapsed,
        DisplayMode::Hidden,
    ];

    /// The name in the settings file.
    pub(crate) fn key(self) -> &'static str {
        match self {
            DisplayMode::Compact => "compact",
            DisplayMode::Classic => "classic",
            DisplayMode::Collapsed => "collapsed",
            DisplayMode::Hidden => "hidden",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            DisplayMode::Compact => "Compact",
            DisplayMode::Classic => "Classic",
            DisplayMode::Collapsed => "Collapsed",
            DisplayMode::Hidden => "Hidden",
        }
    }

    /// The Command Palette's and the View menu's name for choosing it.
    pub(crate) fn command_label(self) -> &'static str {
        match self {
            DisplayMode::Compact => "Compact Ribbon",
            DisplayMode::Classic => "Classic Ribbon",
            DisplayMode::Collapsed => "Collapsed Ribbon",
            DisplayMode::Hidden => "Hidden Ribbon",
        }
    }

    /// The mode the settings file names; the default for anything else.
    pub(crate) fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|m| m.key().eq_ignore_ascii_case(s.trim()))
            .unwrap_or_default()
    }

    /// The next mode, for the shortcut that cycles through them.
    pub(crate) fn next(self) -> Self {
        match self {
            DisplayMode::Compact => DisplayMode::Classic,
            DisplayMode::Classic => DisplayMode::Collapsed,
            DisplayMode::Collapsed => DisplayMode::Hidden,
            DisplayMode::Hidden => DisplayMode::Compact,
        }
    }

    /// The Action that chooses this mode.
    pub(crate) fn action(self) -> Box<dyn Action> {
        match self {
            DisplayMode::Compact => Box::new(RibbonCompact),
            DisplayMode::Classic => Box::new(RibbonClassic),
            DisplayMode::Collapsed => Box::new(RibbonCollapsed),
            DisplayMode::Hidden => Box::new(RibbonHidden),
        }
    }

    /// The Ribbon's height in the window: the Collapsed overlay is drawn
    /// over the Document and adds nothing. Hidden takes none (but see
    /// `Ribbon::height`).
    pub(crate) fn height(self) -> f32 {
        match self {
            DisplayMode::Compact => RIBBON_H,
            DisplayMode::Classic => STRIP_H + CLASSIC_BODY_H,
            DisplayMode::Collapsed => STRIP_H,
            DisplayMode::Hidden => 0.0,
        }
    }

    /// A tab opens its commands as an overlay: Collapsed, and Hidden while
    /// KeyTips show its tab strip.
    pub(crate) fn overlays(self) -> bool {
        matches!(self, DisplayMode::Collapsed | DisplayMode::Hidden)
    }

    /// The user's mode, from their settings.
    pub(crate) fn current(cx: &App) -> Self {
        settings::get(cx, SETTING).map_or_else(Self::default, |s| Self::parse(&s))
    }

    /// Make `self` the user's mode: saved, and shown in every window.
    pub(crate) fn choose(self, cx: &mut App) {
        if self == DisplayMode::Hidden && Self::current(cx) != self {
            // Once the window that asked can be updated. Before the setting
            // is saved: that it could not be is the Notice to keep.
            cx.defer(tell_hidden);
        }
        settings::set(cx, SETTING, self.key());
    }
}

/// Say how to get the Ribbon back: the menu that hid it went with it.
fn tell_hidden(cx: &mut App) {
    use gpui_kit::component::kbd::Kbd;
    let Some((window, ws)) = crate::agents::windows_by_use(cx).into_iter().next() else {
        return;
    };
    let _ = window.update(cx, |_, window, cx| {
        let context = KeyContext::parse("Workspace").unwrap_or_default();
        let key = window
            .highest_precedence_binding_for_action_in_context(&CycleRibbonDisplayMode, context)
            .and_then(|b| {
                let k = b.keystrokes().first()?;
                Some(Kbd::format(&Keystroke {
                    modifiers: *k.modifiers(),
                    key: k.key().into(),
                    key_char: None,
                }))
            });
        if let Some(key) = key {
            ws.update(cx, |ws, cx| {
                ws.inform(format!("The Ribbon is hidden. {key} shows it again."), cx)
            });
        }
    });
}

impl Ribbon {
    /// The Hidden Ribbon shows its tab strip now: KeyTips are on, a tab's
    /// overlay or the File menu is open, or a menu inside it has the
    /// keyboard.
    pub(crate) fn revealed(&self) -> bool {
        self.display == DisplayMode::Hidden
            && (!self.keytips.is_off() || self.overlay || self.file_menu_open() || self.inner_focus)
    }

    /// The keyboard went from the Ribbon to a menu or field inside it:
    /// KeyTips end, as a click on a button ends them, but the overlay
    /// stays open and the Hidden Ribbon shown, or the menu would close
    /// with them.
    pub(crate) fn focus_inside(&mut self, cx: &mut Context<Self>) {
        self.inner_focus = true;
        if !self.keytips.is_off() {
            self.keytips = keytips::KeyTips::Off;
            self.announce("KeyTips off", cx);
        }
        cx.notify();
    }

    /// The keyboard left the menu inside the Ribbon. Whether it had been
    /// there.
    pub(crate) fn inner_focus_done(&mut self, cx: &mut Context<Self>) -> bool {
        let was = std::mem::take(&mut self.inner_focus);
        if was {
            cx.notify();
        }
        was
    }

    /// The Ribbon's height now: its mode's, or the tab strip's while the
    /// Hidden Ribbon is revealed.
    pub(crate) fn height(&self) -> f32 {
        if self.revealed() {
            STRIP_H
        } else {
            self.display.height()
        }
    }

    /// Follow the user's Display Mode: called on every Workspace render;
    /// the first call reads it, and observes the settings for changes.
    pub(crate) fn follow_display(this: &Entity<Self>, window: &Window, cx: &mut App) {
        if this.read(cx).settings_sub.is_some() {
            return;
        }
        this.update(cx, |r, cx| {
            r.settings_sub = Some(cx.observe_global_in::<settings::UserSettings>(
                window,
                |r, window, cx| {
                    let mode = DisplayMode::current(cx);
                    r.set_display(mode, window, cx);
                },
            ));
            // Nothing is open yet, so there is no keyboard to give back.
            r.display = DisplayMode::current(cx);
        });
    }

    /// Show the Ribbon in `mode` (this Ribbon only; `DisplayMode::choose`
    /// is the user's choice). KeyTips and the Collapsed overlay end, and
    /// the keyboard goes back to where it was: their badges and buttons
    /// may not be shown in the new mode.
    pub(crate) fn set_display(
        &mut self,
        mode: DisplayMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.display != mode {
            self.keytips_off(true, window, cx);
            self.close_overlay(true, window, cx);
            self.close_file_menu(window, cx);
            self.display = mode;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn display(&self) -> DisplayMode {
        self.display
    }

    /// The Collapsed overlay is open.
    #[cfg(test)]
    pub(crate) fn overlay_open(&self) -> bool {
        self.overlay
    }

    /// A mouse down away from the Collapsed overlay, in the Document, while
    /// it is open: close it and consume the click (in the capture phase),
    /// so the click does nothing else. Not while the overlay's language list
    /// or grid picker is open: clicks there are theirs. Returns whether it
    /// closed the overlay; the caller then gives the keyboard to the
    /// Document.
    pub(crate) fn dismiss_overlay(this: &Entity<Self>, window: &mut Window, cx: &mut App) -> bool {
        let r = this.read(cx);
        if !r.overlay || r.lang_open || r.diagram_open || r.picker_open {
            return false;
        }
        cx.stop_propagation();
        this.update(cx, |r, cx| r.close_overlay(false, window, cx));
        true
    }

    /// Open `tab`'s commands over the Document (Collapsed mode), with the
    /// keyboard on the Ribbon so Escape closes them.
    pub(crate) fn open_overlay(
        &mut self,
        tab: RibbonTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_tab(tab, cx);
        if self.tab != tab || !(self.display.overlays() || self.cramped) {
            return;
        }
        if !self.overlay {
            self.overlay = true;
            self.focus_ribbon(window, cx);
            cx.notify();
        }
    }

    /// Close the Collapsed overlay. `refocus`: give the keyboard back to
    /// the Document (not when a command does that itself), if the Ribbon
    /// still has it: a click that closed the overlay may have put it
    /// somewhere else.
    pub(crate) fn close_overlay(
        &mut self,
        refocus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.overlay {
            return;
        }
        self.overlay = false;
        self.picker_open = false;
        self.lang_open = false;
        self.diagram_open = false;
        if refocus && self.keytips.is_off() {
            if self.has_keyboard(window, cx) {
                self.restore_focus(window, cx);
            } else {
                self.prev_focus = None;
            }
        }
        cx.notify();
    }

    /// A tab header was clicked: in Collapsed mode it opens (or closes)
    /// that tab's overlay. A click ends KeyTips (the button keeps the
    /// keyboard where it was, so the Ribbon's blur does not).
    pub(crate) fn click_tab(
        &mut self,
        tab: RibbonTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_open = self.overlay && self.tab == tab;
        self.keytips_off(true, window, cx);
        if !self.display.overlays() {
            self.close_overlay(true, window, cx);
            self.show_tab(tab, cx);
            return;
        }
        if was_open {
            self.close_overlay(true, window, cx);
        } else {
            self.open_overlay(tab, window, cx);
        }
    }

    /// The switcher at the Ribbon's right edge: a menu of the three modes,
    /// the current one checked.
    pub(crate) fn display_switcher(&self) -> impl IntoElement {
        let current = self.display;
        Button::new("ribbon-display")
            .ghost()
            .debug_selector(|| "ribbon-display".into())
            .icon(Icon::new(assets::IconName::ChevronDown))
            .accessibility_label("Ribbon Display Options")
            .tooltip_with_action(
                "Ribbon Display Options",
                &CycleRibbonDisplayMode,
                Some("Workspace"),
            )
            .dropdown_menu(move |mut menu, _, _| {
                for m in DisplayMode::ALL {
                    menu = menu.menu_with_check(m.label(), m == current, m.action());
                }
                menu
            })
    }

    /// The bar of the open tab's commands, laid out for the mode.
    pub(crate) fn group(&self, g: ToolbarGroup, caption: &'static str) -> AnyElement {
        if self.display != DisplayMode::Classic {
            return g.into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .items_center()
            .h_full()
            .justify_between()
            // As tall as its buttons: left to itself the group is laid out
            // shorter and they overflow it, up across the border above.
            .child(g.h(px(CLASSIC_BUTTON_H)).flex_shrink_0())
            .child(
                div()
                    .debug_selector(move || format!("caption-{caption}"))
                    .text_size(px(10.))
                    .text_color(crate::appearance::current().muted)
                    .pb(px(2.))
                    .child(caption),
            )
            .into_any_element()
    }

    /// A command button's face: its icon (Compact and the overlay), or in
    /// Classic mode its icon over its caption, in up to two lines broken
    /// between words.
    pub(crate) fn face(&self, b: Button, icon: impl Into<Icon>, caption: &'static str) -> Button {
        let b = b.debug_selector(move || format!("face-{caption}"));
        if self.display != DisplayMode::Classic {
            return b.icon(Icon::new(icon));
        }
        let (first, second) = caption_lines(caption);
        b.min_w(px(CLASSIC_MIN_W)).h(px(CLASSIC_BUTTON_H)).child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.))
                .child(Icon::new(icon))
                .child(
                    div()
                        .debug_selector(move || format!("classic-{caption}"))
                        .flex()
                        .flex_col()
                        .items_center()
                        .text_size(px(10.))
                        .line_height(px(11.))
                        .child(first)
                        .children(second),
                ),
        )
    }

    /// The open tab's commands in the row that is left for them. Those that
    /// do not fit are cut off, and a button at the row's end opens them all
    /// as the Collapsed Ribbon does.
    fn fitted(&self, bar: Option<Toolbar>, cx: &mut Context<Self>) -> Div {
        let row = div().flex_1().min_w(px(0.)).flex().relative();
        let more = self.cramped.then(|| {
            Button::new("ribbon-more")
                .ghost()
                .debug_selector(|| "ribbon-more".into())
                .icon(Icon::new(assets::IconName::ChevronsRight))
                .accessibility_label("More Commands")
                .tooltip("More Commands")
                .selected(self.overlay)
                .aria_expanded(self.overlay)
                .on_click(cx.listener(|r, _, window, cx| {
                    r.keytips_off(true, window, cx);
                    if r.overlay {
                        r.close_overlay(true, window, cx);
                    } else {
                        r.open_overlay(r.tab, window, cx);
                    }
                }))
        });
        let Some(bar) = bar else {
            // They are in the overlay.
            return row.items_center().justify_end().children(more);
        };
        let (width, seen) = (self.bar_width.clone(), self.bar_width.clone());
        let (me, cramped) = (cx.entity().downgrade(), self.cramped);
        row.items_stretch()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_x_hidden()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_shrink_0()
                            .relative()
                            .h_full()
                            .flex()
                            .items_center()
                            .child(bar)
                            .child(
                                canvas(move |b, _, _| width.set(b.size.width), |_, _, _, _| {})
                                    .absolute()
                                    .size_full(),
                            ),
                    ),
            )
            .children(more.map(|b| div().flex_shrink_0().flex().items_center().child(b)))
            // Measured after the commands, across the whole row, so the
            // button itself makes no difference.
            .child(
                canvas(
                    move |b, window, cx| {
                        let now = seen.get() > b.size.width + px(0.5);
                        if now != cramped {
                            window.defer(cx, move |window, cx| {
                                // Gone if the window closed meanwhile.
                                let _ = me.update(cx, |r, cx| r.set_cramped(now, window, cx));
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
    }

    /// The open tab's commands fit in the Ribbon, or do not.
    fn set_cramped(&mut self, cramped: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.cramped == cramped {
            return;
        }
        self.cramped = cramped;
        // KeyTips name commands by their buttons: all must show.
        if cramped && matches!(self.keytips, keytips::KeyTips::Commands(_)) {
            self.open_overlay(self.tab, window, cx);
        }
        cx.notify();
    }

    /// The Ribbon's layout for its mode, around the tab strip, the open
    /// tab's bar and the switcher.
    pub(crate) fn layout(
        &mut self,
        tabs: AnyElement,
        bar: Toolbar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let sep = || {
            div()
                .w(px(1.))
                .h(px(18.))
                .mx_1()
                .bg(crate::appearance::current().border)
        };
        let switcher = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .child(about_button(cx))
            .child(self.display_switcher());
        let root = div()
            .size_full()
            .bg(crate::appearance::current().surface)
            .border_b_1()
            .border_color(crate::appearance::current().border);
        // Where the tabs are, so a click on one does not count as a click
        // away from the overlay.
        let bounds = self.strip_bounds.clone();
        let strip = canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
            .absolute()
            .size_full();
        let (bar, overlay) = if self.overlay {
            (None, Some(self.overlay_panel(bar, window, cx)))
        } else {
            (Some(bar), None)
        };
        match self.display {
            DisplayMode::Compact => root
                .relative()
                .flex()
                .items_center()
                .px_2()
                .child(tabs)
                .child(sep())
                .child(self.fitted(bar, cx))
                .child(switcher)
                .child(strip)
                .children(overlay),
            DisplayMode::Classic => root
                .relative()
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(STRIP_H))
                        .flex()
                        .items_center()
                        .px_2()
                        .child(tabs)
                        .child(div().flex_1())
                        .child(switcher),
                )
                .child(
                    div()
                        .debug_selector(|| "classic-body".into())
                        .flex_1()
                        .flex()
                        .items_stretch()
                        .px_2()
                        .border_t_1()
                        .border_color(crate::appearance::current().border_muted)
                        .child(self.fitted(
                            bar.map(|b| {
                                b.h_full()
                                    .items_stretch()
                                    .pt(px(CLASSIC_PAD_TOP))
                                    .pb(px(CLASSIC_PAD_BOTTOM))
                            }),
                            cx,
                        )),
                )
                .child(strip)
                .children(overlay),
            DisplayMode::Hidden if !self.revealed() => root.h(px(0.)).border_b_0(),
            DisplayMode::Collapsed | DisplayMode::Hidden => root
                .relative()
                .flex()
                .items_center()
                .px_2()
                .child(tabs)
                .child(div().flex_1())
                .child(switcher)
                .child(strip)
                .children(overlay),
        }
    }

    /// The overlay of the Collapsed Ribbon, or of one too narrow for the
    /// open tab's commands: all of them, drawn below the Ribbon over the
    /// Document, in as many rows as they take.
    fn overlay_panel(
        &self,
        bar: Toolbar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let strip = self.strip_bounds.clone();
        let panel = div()
            .id("ribbon-overlay")
            .occlude()
            .flex()
            .items_center()
            .px_2()
            // As wide as the window, so it covers the row below whole
            // rather than cutting across tabs or a banner.
            .w(window.viewport_size().width)
            // A little taller than the Compact row, for KeyTip badges.
            .min_h(px(RIBBON_H + 6.))
            .py(px(2.))
            .bg(crate::appearance::current().surface)
            .border_b_1()
            .border_color(crate::appearance::current().border)
            .shadow_md()
            .child(bar.flex_1().min_w(px(0.)).flex_wrap())
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |r, ev: &MouseUpEvent, window, cx| {
                    // A tab click is the tab's; the language list and the
                    // grid picker are the overlay's own.
                    if strip.get().is_some_and(|b| b.contains(&ev.position))
                        || r.lang_open
                        || r.diagram_open
                        || r.picker_open
                    {
                        return;
                    }
                    r.close_overlay(true, window, cx);
                }),
            );
        div()
            .absolute()
            .left_0()
            .top(px(self.height()))
            .child(deferred(anchored().snap_to_window().child(panel)).with_priority(1))
            .into_any_element()
    }
}

/// A caption in one line, or two balanced lines broken at a space.
pub(crate) fn caption_lines(caption: &'static str) -> (&'static str, Option<&'static str>) {
    let best = caption
        .match_indices(' ')
        .map(|(i, _)| i)
        .min_by_key(|&i| i.max(caption.len() - i - 1));
    match best.and_then(|i| Some((caption.get(..i)?, caption.get(i + 1..)?))) {
        Some((a, b)) => (a, Some(b)),
        None => (caption, None),
    }
}

/// The Critter at the Ribbon's right edge: About MarkAround, on every
/// platform (macOS also has it in the app menu). It runs as the Ribbon's
/// other commands do, so it closes KeyTips and the Collapsed overlay.
fn about_button(cx: &mut Context<Ribbon>) -> Button {
    Button::new("about")
        .ghost()
        .icon(Icon::empty().path(crate::about::CRITTER_PATH))
        .accessibility_label("About MarkAround")
        .tooltip_with_action("About MarkAround", &crate::about::About, Some("Workspace"))
        .on_click(cx.listener(|r, _, window, cx| r.dispatch(&crate::about::About, window, cx)))
}

#[cfg(test)]
mod tests {
    use super::{caption_lines, DisplayMode};

    #[test]
    fn captions_break_between_words_in_balance() {
        assert_eq!(caption_lines("Bold"), ("Bold", None));
        assert_eq!(
            caption_lines("Clear Formatting"),
            ("Clear", Some("Formatting"))
        );
        assert_eq!(
            caption_lines("Insert Column Right"),
            ("Insert", Some("Column Right"))
        );
    }

    #[test]
    fn modes_round_trip_through_their_names() {
        for m in DisplayMode::ALL {
            assert_eq!(DisplayMode::parse(m.key()), m);
            assert_eq!(DisplayMode::parse(&m.label().to_uppercase()), m);
        }
        assert_eq!(DisplayMode::parse("ribbon?"), DisplayMode::Compact);
        let mut m = DisplayMode::Compact;
        for _ in 0..DisplayMode::ALL.len() {
            m = m.next();
        }
        assert_eq!(m, DisplayMode::Compact);
    }
}
