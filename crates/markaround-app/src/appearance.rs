//! The app's colours, for each Appearance (GLOSSARY: Appearance), and
//! which Appearance is drawn.
//!
//! Every colour MarkAround draws itself (the canvas, the status bar, the
//! banners, the panels, the overlays) is a field of [`Palette`], named
//! for what it is, not where it is used. There is one Palette per
//! Appearance: [`LIGHT`], GitHub's light look, and [`DARK`], GitHub's
//! dark one. Nothing outside this module writes a colour literal
//! (`no_colour_literals_outside_the_palette`). gpui-kit's shell (the
//! Ribbon's widgets, menus, dialogs, inputs) has its own Theme, switched
//! to the same Appearance here.
//!
//! The Appearance follows the system's (the window's) unless the user
//! picks Light or Dark: [`AppearanceSetting`], saved in the settings file
//! under `appearance` and applied to every window at once. All windows
//! share one Appearance, as they share gpui-kit's Theme, so the active
//! one is kept per thread (the UI thread) where the painting code, which
//! shapes text without an `App`, can read it.

use crate::settings;
use gpui_kit::{Action, App, Rgba, Window, WindowAppearance};
use markaround_highlight::Role;
use std::cell::Cell;

/// The settings file's key for the user's choice.
pub(crate) const SETTING: &str = "appearance";

/// Whether MarkAround is drawn Light or Dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Appearance {
    #[default]
    Light,
    Dark,
}

impl Appearance {
    /// The Appearance of a window the system draws as `system`.
    pub(crate) fn of_system(system: WindowAppearance) -> Self {
        match system {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Appearance::Dark,
            WindowAppearance::Light | WindowAppearance::VibrantLight => Appearance::Light,
        }
    }

    pub(crate) fn palette(self) -> &'static Palette {
        match self {
            Appearance::Light => &LIGHT,
            Appearance::Dark => &DARK,
        }
    }
}

/// The user's Appearance: the system's, or always Light or Dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AppearanceSetting {
    #[default]
    System,
    Light,
    Dark,
}

impl AppearanceSetting {
    pub(crate) const ALL: [AppearanceSetting; 3] = [
        AppearanceSetting::System,
        AppearanceSetting::Light,
        AppearanceSetting::Dark,
    ];

    /// The name in the settings file.
    pub(crate) fn key(self) -> &'static str {
        match self {
            AppearanceSetting::System => "system",
            AppearanceSetting::Light => "light",
            AppearanceSetting::Dark => "dark",
        }
    }

    /// The name in the Ribbon's menu.
    pub(crate) fn label(self) -> &'static str {
        match self {
            AppearanceSetting::System => "System",
            AppearanceSetting::Light => "Light",
            AppearanceSetting::Dark => "Dark",
        }
    }

    /// The Command Palette's name for choosing it.
    pub(crate) fn command_label(self) -> &'static str {
        match self {
            AppearanceSetting::System => "Appearance: System",
            AppearanceSetting::Light => "Appearance: Light",
            AppearanceSetting::Dark => "Appearance: Dark",
        }
    }

    /// The setting the settings file names; System for anything else.
    pub(crate) fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|a| a.key().eq_ignore_ascii_case(s.trim()))
            .unwrap_or_default()
    }

    /// The Action that chooses this setting.
    pub(crate) fn action(self) -> Box<dyn Action> {
        match self {
            AppearanceSetting::System => Box::new(crate::ribbon::AppearanceSystem),
            AppearanceSetting::Light => Box::new(crate::ribbon::AppearanceLight),
            AppearanceSetting::Dark => Box::new(crate::ribbon::AppearanceDark),
        }
    }

    /// The Appearance drawn under this setting while the system's is
    /// `system`: the system's, unless the user picked one.
    pub(crate) fn resolve(self, system: WindowAppearance) -> Appearance {
        match self {
            AppearanceSetting::System => Appearance::of_system(system),
            AppearanceSetting::Light => Appearance::Light,
            AppearanceSetting::Dark => Appearance::Dark,
        }
    }

    /// The user's setting, from their settings file.
    pub(crate) fn current(cx: &App) -> Self {
        settings::get(cx, SETTING).map_or_else(Self::default, |s| Self::parse(&s))
    }

    /// Make `self` the user's setting: saved, and drawn in every window
    /// (`window` tells the system's Appearance).
    /// The window chrome the system draws (titlebars, the Open and Save
    /// sheets): forced to the pick, or the system's for System.
    fn chrome(self) -> Option<WindowAppearance> {
        match self {
            AppearanceSetting::System => None,
            AppearanceSetting::Light => Some(WindowAppearance::Light),
            AppearanceSetting::Dark => Some(WindowAppearance::Dark),
        }
    }

    /// Make `self` the user's setting: saved, and drawn in every window.
    pub(crate) fn choose(self, cx: &mut App) {
        settings::set(cx, SETTING, self.key());
        apply(cx);
    }
}

/// Draw every window in the Appearance the settings now say.
pub(crate) fn apply(cx: &mut App) {
    // The chrome first: on macOS a window's Appearance is the one it was
    // last told, so the system's own, once no pick forces it, is only the
    // app's.
    set_chrome(AppearanceSetting::current(cx), cx);
    follow(cx.window_appearance(), cx);
}

thread_local! {
    /// The Appearance every window is drawn in now.
    static ACTIVE: Cell<Appearance> = const { Cell::new(Appearance::Light) };
    /// The window chrome last asked of the system (`None` inside: the
    /// system's); `None` before the first ask.
    static CHROME: Cell<Option<Option<WindowAppearance>>> = const { Cell::new(None) };
}

/// Ask the system to draw its window chrome (titlebars, sheets) as
/// `setting` says, unless it was asked that already. A no-op on Linux and
/// Windows, where MarkAround draws its own.
fn set_chrome(setting: AppearanceSetting, cx: &mut App) {
    let want = Some(setting.chrome());
    if CHROME.with(|c| c.replace(want)) != want {
        cx.set_window_appearance(setting.chrome());
    }
}

/// The window chrome last asked of the system: `None` before any ask.
#[cfg(test)]
pub(crate) fn chrome_asked() -> Option<Option<WindowAppearance>> {
    CHROME.with(Cell::get)
}

/// Forget what was drawn, as a new app starts: Light, and the system's
/// chrome not yet asked for. Tests share a thread's state.
#[cfg(test)]
pub(crate) fn reset_for_tests() {
    ACTIVE.with(|a| a.set(Appearance::Light));
    CHROME.with(|c| c.set(None));
}

/// Draw in `a` from now on, without asking anything else (tests of
/// what is drawn in each Appearance).
#[cfg(test)]
pub(crate) fn set_for_tests(a: Appearance) {
    ACTIVE.with(|c| c.set(a));
}

/// The Appearance every window is drawn in now.
pub(crate) fn appearance() -> Appearance {
    ACTIVE.with(Cell::get)
}

/// The colours to draw with now.
pub(crate) fn current() -> &'static Palette {
    appearance().palette()
}

/// Draw every window in the Appearance the user's setting gives while the
/// system's is `system`, with gpui-kit's Theme to match. Windows are
/// redrawn only when that changes something.
pub(crate) fn follow(system: WindowAppearance, cx: &mut App) {
    let setting = AppearanceSetting::current(cx);
    set_chrome(setting, cx);
    let to = setting.resolve(system);
    let changed = ACTIVE.with(|a| a.replace(to)) != to;
    let dark = to == Appearance::Dark;
    // A bare Editor (in tests) has no shell, so no Theme to switch.
    let theme_stale = cx
        .try_global::<gpui_kit::component::Theme>()
        .is_some_and(|t| t.is_dark() != dark);
    if theme_stale {
        let mode = if dark {
            gpui_kit::component::ThemeMode::Dark
        } else {
            gpui_kit::component::ThemeMode::Light
        };
        // Redraws every window.
        gpui_kit::component::Theme::change(mode, None, cx);
    } else if changed {
        cx.refresh_windows();
    }
}

/// Draw in `window`'s system Appearance now, and follow it as it changes.
pub(crate) fn watch(window: &mut Window, cx: &mut App) {
    follow(window.appearance(), cx);
    window
        .observe_window_appearance(|window, cx| follow(window.appearance(), cx))
        .detach();
}

/// An opaque colour from its `0xRRGGBB` hex code.
const fn hex(c: u32) -> Rgba {
    hexa((c << 8) | 0xff)
}

/// A colour from its `0xRRGGBBAA` hex code.
const fn hexa(c: u32) -> Rgba {
    let [r, g, b, a] = c.to_be_bytes();
    Rgba {
        r: r as f32 / 255.,
        g: g as f32 / 255.,
        b: b as f32 / 255.,
        a: a as f32 / 255.,
    }
}

/// Every colour MarkAround draws itself, for one Appearance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Palette {
    /// The page: the Document's canvas, dialogs, the active tab.
    pub background: Rgba,
    /// Chrome around the page: the Ribbon, the status bar, panels; also a
    /// table's `+` buttons.
    pub surface: Rgba,
    /// Chrome a step further back or hovered: inactive tabs, the tab bar.
    pub surface_hover: Rgba,
    /// Text.
    pub text: Rgba,
    /// Secondary text: captions, the status bar, hints.
    pub muted: Rgba,
    /// Faint ink: revealed Markdown syntax, files that do not open, icons
    /// at rest, scrollbar-like grips when hovered.
    pub faint: Rgba,
    /// Text of a command that is off.
    pub disabled: Rgba,
    /// Quoted text and image chips' labels.
    pub quote_text: Rgba,
    /// Links, and a ticked task's box.
    pub link: Rgba,
    /// What is drawn on a ticked task's box (its check mark).
    pub on_link: Rgba,
    /// The current item's border, the focused pane's underline, a match.
    pub accent: Rgba,
    /// The current item's background (in the File Tree, the Outline).
    pub selected_bg: Rgba,
    /// Borders between chrome, and a table's grips at rest.
    pub border: Rgba,
    /// Fainter borders inside chrome.
    pub border_muted: Rgba,
    /// A block quote's bar.
    pub quote_bar: Rgba,
    /// A thematic break.
    pub rule: Rgba,
    /// A table's grid lines.
    pub table_grid: Rgba,
    /// A table's striped rows.
    pub table_stripe: Rgba,
    /// Inline code's background.
    pub code_bg: Rgba,
    /// A code or math block's background, and an image still loading.
    pub code_block_bg: Rgba,
    /// An inline image's chip.
    pub chip_bg: Rgba,
    /// An unticked task's box border.
    pub checkbox_border: Rgba,
    /// Selected text's highlight (translucent).
    pub selection: Rgba,
    /// The caret, and where a dragged row or column lands.
    pub caret: Rgba,
    /// Where dragged image files would be inserted.
    pub drop_caret: Rgba,
    /// Where an Agent Edit landed, at full strength.
    pub agent_tint: Rgba,
    /// A Find Bar match, and the current one, under the text: the text
    /// keeps AA contrast on either.
    pub find_match: Rgba,
    pub find_current: Rgba,
    /// Focus mode's veil over the lines outside the caret's block: the
    /// page colour, mostly opaque.
    pub focus_veil: Rgba,
    /// The canvas's scrollbar thumb, at rest and hovered or dragged.
    pub thumb: Rgba,
    pub thumb_hot: Rgba,
    /// Error text: a read-only Document, a Folder that cannot be read, a
    /// broken image.
    pub error: Rgba,
    /// An error notice's background.
    pub error_bg: Rgba,
    /// A broken image's chip.
    pub error_chip_bg: Rgba,
    /// A banner asking the user something (a Document changed on disk).
    pub banner_bg: Rgba,
    /// An informational bar (remote images blocked).
    pub info_bg: Rgba,
    /// A KeyTip badge.
    pub badge_bg: Rgba,
    pub badge_text: Rgba,
    /// The veil behind a modal overlay.
    pub scrim: Rgba,
    /// The app icon's tile (`assets/icon.svg`): the same in both.
    pub brand: Rgba,
    /// GitHub alerts' colours.
    pub alert_note: Rgba,
    pub alert_tip: Rgba,
    pub alert_important: Rgba,
    pub alert_warning: Rgba,
    pub alert_caution: Rgba,
    /// Highlighted code's colours, on `code_block_bg`.
    pub syntax: SyntaxColors,
}

/// The colour of each highlighted code [`Role`]. Each keeps WCAG AA
/// contrast (4.5:1) on `code_block_bg`; comments, which recede, keep 3:1
/// (`syntax_colours_keep_their_contrast`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SyntaxColors {
    pub keyword: Rgba,
    pub string: Rgba,
    pub comment: Rgba,
    pub constant: Rgba,
    pub function: Rgba,
    pub type_: Rgba,
    pub punctuation: Rgba,
    pub property: Rgba,
    pub inserted: Rgba,
    pub deleted: Rgba,
}

impl SyntaxColors {
    pub(crate) fn of(&self, role: Role) -> Rgba {
        match role {
            Role::Keyword => self.keyword,
            Role::String => self.string,
            Role::Comment => self.comment,
            Role::Constant => self.constant,
            Role::Function => self.function,
            Role::Type => self.type_,
            Role::Punctuation => self.punctuation,
            Role::Property => self.property,
            Role::Inserted => self.inserted,
            Role::Deleted => self.deleted,
        }
    }
}

/// GitHub's light look.
pub(crate) const LIGHT: Palette = Palette {
    background: hex(0xffffff),
    surface: hex(0xf6f8fa),
    surface_hover: hex(0xeaeef2),
    text: hex(0x1f2328),
    muted: hex(0x57606a),
    faint: hex(0x8c959f),
    disabled: hex(0xaab1b9),
    quote_text: hex(0x59636e),
    link: hex(0x0969da),
    on_link: hex(0xffffff),
    accent: hex(0x0969da),
    selected_bg: hex(0xddf4ff),
    border: hex(0xd0d7de),
    border_muted: hex(0xe5e7eb),
    quote_bar: hex(0xd1d9e0),
    rule: hex(0xd1d9e0),
    table_grid: hex(0xd1d9e0),
    table_stripe: hex(0xf6f8fa),
    code_bg: hex(0xeff1f3),
    code_block_bg: hex(0xf6f8fa),
    chip_bg: hex(0xeef1f5),
    checkbox_border: hex(0x8c959f),
    selection: hexa(0x2563eb55),
    caret: hex(0x2563eb),
    drop_caret: hex(0xea580c),
    agent_tint: hex(0xf59e0b),
    find_match: hex(0xfff5b8),
    find_current: hex(0xffc777),
    focus_veil: hexa(0xffffffb8),
    thumb: hexa(0x8c959f80),
    thumb_hot: hexa(0x57606ab0),
    error: hex(0xb91c1c),
    error_bg: hex(0xfee2e2),
    error_chip_bg: hex(0xfff5f5),
    banner_bg: hex(0xfef3c7),
    info_bg: hex(0xeef4ff),
    badge_bg: hex(0x24292f),
    badge_text: hex(0xffffff),
    scrim: hexa(0x0000001f),
    brand: hex(0x0891b2),
    alert_note: hex(0x0969da),
    alert_tip: hex(0x1a7f37),
    alert_important: hex(0x8250df),
    alert_warning: hex(0x9a6700),
    alert_caution: hex(0xcf222e),
    syntax: SyntaxColors {
        keyword: hex(0xcf222e),
        string: hex(0x0a3069),
        comment: hex(0x59636e),
        constant: hex(0x0550ae),
        function: hex(0x8250df),
        type_: hex(0x953800),
        punctuation: hex(0x424a53),
        property: hex(0x116329),
        inserted: hex(0x116329),
        deleted: hex(0x82071e),
    },
};

/// GitHub's dark look. Text keeps WCAG AA contrast (4.5:1) on the page
/// and on the chrome it is drawn on.
pub(crate) const DARK: Palette = Palette {
    background: hex(0x0d1117),
    surface: hex(0x161b22),
    surface_hover: hex(0x21262d),
    text: hex(0xe6edf3),
    muted: hex(0x9198a1),
    faint: hex(0x768390),
    disabled: hex(0x656c76),
    quote_text: hex(0x9198a1),
    link: hex(0x4493f8),
    on_link: hex(0x0d1117),
    accent: hex(0x4493f8),
    selected_bg: hex(0x1d3047),
    border: hex(0x3d444d),
    border_muted: hex(0x2a3038),
    quote_bar: hex(0x3d444d),
    rule: hex(0x3d444d),
    table_grid: hex(0x3d444d),
    table_stripe: hex(0x151b23),
    code_bg: hex(0x262c36),
    code_block_bg: hex(0x161b22),
    chip_bg: hex(0x262c36),
    checkbox_border: hex(0x768390),
    selection: hexa(0x388bfd66),
    caret: hex(0x4493f8),
    drop_caret: hex(0xf0883e),
    agent_tint: hex(0xd29922),
    find_match: hex(0x2b2a17),
    find_current: hex(0x5a4200),
    focus_veil: hexa(0x0d1117b8),
    thumb: hexa(0x76839080),
    thumb_hot: hexa(0x9198a1b0),
    error: hex(0xff7b72),
    error_bg: hex(0x3a1d1f),
    error_chip_bg: hex(0x25171c),
    banner_bg: hex(0x2e2614),
    info_bg: hex(0x15233a),
    badge_bg: hex(0xe6edf3),
    badge_text: hex(0x0d1117),
    scrim: hexa(0x00000066),
    brand: hex(0x0891b2),
    alert_note: hex(0x4493f8),
    alert_tip: hex(0x3fb950),
    alert_important: hex(0xab7df8),
    alert_warning: hex(0xd29922),
    alert_caution: hex(0xf85149),
    syntax: SyntaxColors {
        keyword: hex(0xff7b72),
        string: hex(0xa5d6ff),
        comment: hex(0x8b949e),
        constant: hex(0x79c0ff),
        function: hex(0xd2a8ff),
        type_: hex(0xffa657),
        punctuation: hex(0xb1bac4),
        property: hex(0x7ee787),
        inserted: hex(0x7ee787),
        deleted: hex(0xffa198),
    },
};

#[cfg(test)]
mod tests {
    use super::*;

    /// System follows the window's appearance; a pick of Light or Dark
    /// wins over it.
    #[test]
    fn system_follows_the_window_and_a_pick_wins() {
        use AppearanceSetting as S;
        use WindowAppearance as W;
        for (setting, system, want) in [
            (S::System, W::Light, Appearance::Light),
            (S::System, W::VibrantLight, Appearance::Light),
            (S::System, W::Dark, Appearance::Dark),
            (S::System, W::VibrantDark, Appearance::Dark),
            (S::Light, W::Dark, Appearance::Light),
            (S::Light, W::Light, Appearance::Light),
            (S::Dark, W::Light, Appearance::Dark),
            (S::Dark, W::Dark, Appearance::Dark),
        ] {
            assert_eq!(setting.resolve(system), want, "{setting:?} on {system:?}");
        }
        assert_eq!(Appearance::Dark.palette(), &DARK);
        assert_eq!(Appearance::Light.palette(), &LIGHT);
    }

    #[test]
    fn the_setting_parses_its_keys_and_defaults_to_system() {
        for s in AppearanceSetting::ALL {
            assert_eq!(AppearanceSetting::parse(s.key()), s);
        }
        assert_eq!(AppearanceSetting::parse(" Dark "), AppearanceSetting::Dark);
        assert_eq!(AppearanceSetting::parse("sepia"), AppearanceSetting::System);
    }

    /// The setting is saved in the settings file and read back.
    #[test]
    fn the_setting_round_trips_through_the_settings_file() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("settings.conf");
        std::fs::write(&path, "# mine\nribbon_display = classic\n").unwrap();
        for s in AppearanceSetting::ALL {
            let mut u = settings::UserSettings::load(Some(path.clone()));
            u.set_and_save(SETTING, s.key()).unwrap();
            let back = settings::UserSettings::load(Some(path.clone()));
            let read = back.settings.get(SETTING).map(AppearanceSetting::parse);
            assert_eq!(read, Some(s));
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# mine\nribbon_display = classic\nappearance = dark\n"
        );
    }

    /// Following the system switches what is drawn and gpui-kit's Theme;
    /// the user's pick holds whatever the system says.
    #[gpui_kit::test]
    fn follow_switches_the_palette_and_the_shell_theme(cx: &mut gpui_kit::TestAppContext) {
        crate::ribbon::init_for_tests(cx);
        let dark = |cx: &mut gpui_kit::TestAppContext| {
            cx.update(|cx| {
                let theme = gpui_kit::component::Theme::global(cx).is_dark();
                assert_eq!(theme, appearance() == Appearance::Dark);
                theme
            })
        };
        cx.update(|cx| follow(WindowAppearance::Dark, cx));
        assert!(dark(cx));
        assert_eq!(current(), &DARK);
        cx.update(|cx| follow(WindowAppearance::Light, cx));
        assert!(!dark(cx));
        cx.update(|cx| {
            settings::set(cx, SETTING, AppearanceSetting::Dark.key());
            follow(WindowAppearance::Light, cx);
        });
        assert!(dark(cx));
        cx.update(|cx| {
            settings::set(cx, SETTING, AppearanceSetting::Light.key());
            follow(WindowAppearance::Dark, cx);
        });
        assert!(!dark(cx));
    }

    /// The system draws its window chrome (titlebars, sheets) as the
    /// user picked, or as it likes for System; the same ask is not
    /// repeated.
    #[gpui_kit::test]
    fn follow_asks_the_system_for_matching_chrome(cx: &mut gpui_kit::TestAppContext) {
        crate::ribbon::init_for_tests(cx);
        assert_eq!(chrome_asked(), None);
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("settings.conf");
        cx.update(|cx| {
            cx.set_global(settings::UserSettings::load(Some(path)));
            follow(WindowAppearance::Light, cx);
            assert_eq!(chrome_asked(), Some(None));
            AppearanceSetting::Dark.choose(cx);
            assert_eq!(chrome_asked(), Some(Some(WindowAppearance::Dark)));
            assert_eq!(appearance(), Appearance::Dark);
            // The system's Appearance changing leaves the pick alone.
            follow(WindowAppearance::Light, cx);
            assert_eq!(chrome_asked(), Some(Some(WindowAppearance::Dark)));
            AppearanceSetting::Light.choose(cx);
            assert_eq!(chrome_asked(), Some(Some(WindowAppearance::Light)));
            // System gives the chrome back, then reads the system's (the
            // test platform's is Light).
            AppearanceSetting::Dark.choose(cx);
            AppearanceSetting::System.choose(cx);
            assert_eq!(chrome_asked(), Some(None));
            assert_eq!(appearance(), Appearance::Light);
        });
    }

    /// A test starts Light whatever an earlier one on its thread left.
    #[gpui_kit::test]
    fn the_test_init_forgets_an_earlier_appearance(cx: &mut gpui_kit::TestAppContext) {
        ACTIVE.with(|a| a.set(Appearance::Dark));
        CHROME.with(|c| c.set(Some(Some(WindowAppearance::Dark))));
        crate::ribbon::init_for_tests(cx);
        assert_eq!(appearance(), Appearance::Light);
        assert_eq!(chrome_asked(), None);
    }

    /// WCAG 2's relative luminance of an opaque colour.
    fn luminance(c: Rgba) -> f32 {
        let lin = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    }

    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn the_contrast_formula_matches_wcag() {
        let ratio = contrast(hex(0x000000), hex(0xffffff));
        assert!((ratio - 21.0).abs() < 0.01, "{ratio}");
        let ratio = contrast(hex(0x777777), hex(0xffffff));
        assert!((ratio - 4.48).abs() < 0.01, "{ratio}");
    }

    /// Every syntax colour is readable on a code block, in both
    /// Appearances: 4.5:1 (WCAG AA), or 3:1 for comments, which recede.
    #[test]
    fn syntax_colours_keep_their_contrast() {
        for (name, p) in [("light", &LIGHT), ("dark", &DARK)] {
            for role in Role::ALL {
                let ratio = contrast(p.syntax.of(role), p.code_block_bg);
                let least = if role == Role::Comment { 3.0 } else { 4.5 };
                assert!(
                    ratio >= least,
                    "{name} {role:?}: {ratio:.2}:1 on code_block_bg, under {least}:1"
                );
            }
        }
    }

    /// Find Bar matches keep the text readable on them, in both
    /// Appearances: body text at 4.5:1 (WCAG AA), links at 3:1; the
    /// current match stands out from the others, and they from the page.
    #[test]
    fn find_highlights_keep_their_contrast() {
        for (name, p) in [("light", &LIGHT), ("dark", &DARK)] {
            for (which, bg) in [("match", p.find_match), ("current", p.find_current)] {
                let text = contrast(p.text, bg);
                assert!(text >= 4.5, "{name} text on {which}: {text:.2}:1");
                let link = contrast(p.link, bg);
                assert!(link >= 3.0, "{name} link on {which}: {link:.2}:1");
            }
            let apart = contrast(p.find_match, p.find_current);
            assert!(apart >= 1.25, "{name} current vs match: {apart:.2}:1");
            let seen = contrast(p.find_match, p.background);
            assert!(seen >= 1.05, "{name} match vs page: {seen:.2}:1");
        }
    }

    /// Every colour is the Palette's: no colour literal outside this
    /// module, so a new one cannot be drawn in one Appearance only.
    #[test]
    fn no_colour_literals_outside_the_palette() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = vec![src];
        let mut found = vec![];
        while let Some(p) = files.pop() {
            if p.is_dir() {
                files.extend(std::fs::read_dir(&p).unwrap().map(|e| e.unwrap().path()));
                continue;
            }
            if p.extension().is_none_or(|e| e != "rs") || p.ends_with("appearance.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap();
            for (n, line) in text.lines().enumerate() {
                if colour_literal(line) {
                    found.push(format!("{}:{}: {}", p.display(), n + 1, line.trim()));
                }
            }
        }
        assert!(
            found.is_empty(),
            "colours outside the Palette:\n{}",
            found.join("\n")
        );
    }

    /// `line` writes a colour: `rgb(0x…)`, `rgba(0x…)`, `hsla(…)`, or a
    /// bare six- or eight-digit hex number.
    fn colour_literal(line: &str) -> bool {
        let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
        if ["rgb(0x", "rgba(0x", "hsla("]
            .iter()
            .any(|p| compact.contains(p))
        {
            return true;
        }
        line.match_indices("0x").any(|(i, _)| {
            let before = line.get(..i).and_then(|b| b.chars().last());
            let digits = line
                .get(i + 2..)
                .unwrap_or("")
                .chars()
                .take_while(char::is_ascii_hexdigit)
                .count();
            !before.is_some_and(|c| c.is_ascii_alphanumeric()) && matches!(digits, 6 | 8)
        })
    }

    #[test]
    fn the_scan_sees_colour_literals() {
        assert!(colour_literal(".bg(rgb(0xffffff))"));
        assert!(colour_literal("const X: u32 = 0x1f2328;"));
        assert!(colour_literal("rgba( 0x2563eb55 )"));
        assert!(colour_literal(".bg(hsla(0., 0., 0., 0.12))"));
        assert!(!colour_literal("let n = 0x10;"));
        assert!(!colour_literal(".bg(p.background)"));
    }
}
