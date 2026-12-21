//! The app's menus, and the app-wide commands: About, Quit, New Window, New
//! File, Open File and Open Folder, which work with no window open (each opens
//! one), Hide, and Minimize and Zoom, which need a window.
//!
//! On macOS the menu bar holds every command (`menus`): the app menu, File,
//! Edit, Format, Insert, View, Window and Help. Each item runs the same
//! Action as the command's shortcut, Ribbon button and Command Palette
//! entry, read from the Ribbon's own button tables, so a menu never has
//! command logic of its own; macOS shows each item's shortcut from the
//! keymap, and greys out the items no focused element handles. The Edit
//! menu's items are also the OS's Cut, Copy, Paste, Select All, Undo and
//! Redo, so they work in text fields (dialogs, the palette's query) too.
//! The View menu checks the focused window's View Mode, Focus Mode, File
//! Tree and Outline (`MenuState`); the Workspace reports them as it
//! renders (`sync`), and the menu bar is rebuilt only when they change.
//!
//! Windows and Linux have no menu bar: the Ribbon's File menu
//! (`file_menu`, `ribbon/file_menu.rs`) holds the file commands, About
//! and Quit, and the Command Palette the rest.

use crate::about::About;
use crate::appearance::AppearanceSetting;
use crate::edit::{
    Copy, CopyCodeBlock, CopyDiagramPng, CopyDiagramSvg, Cut, Redo, Save, SaveAs, SelectAll, Undo,
};
use crate::live::ViewMode;
use crate::recent::{ClearRecent, OpenRecent, Recent};
use crate::ribbon::{self, DisplayMode};
use crate::settings::OpenSettings;
use crate::workspace::{self as ws, Quit};
use gpui_kit::*;
use markaround_syntax::decorate::Alert;

actions!(markaround, [Hide, HideOthers, ShowAll, Minimize, Zoom]);

pub(crate) fn init(cx: &mut App) {
    crate::workspace::init_quit(cx);
    // A Workspace runs About in its own window; these run when none does.
    cx.on_action(|_: &About, cx| crate::workspace::about_anywhere(cx));
    cx.on_action(|_: &Quit, cx| crate::workspace::quit(cx));
    // A Workspace runs these in its own window; with none open (macOS keeps
    // running), each opens one.
    cx.on_action(|_: &ws::NewFile, cx| ws::new_window(cx));
    // New Window is never a Workspace's: it opens one whatever has focus.
    cx.on_action(|_: &ws::NewWindow, cx| ws::new_window(cx));
    cx.on_action(|_: &ws::OpenFile, cx| ws::open_anywhere(false, cx));
    cx.on_action(|_: &ws::OpenFolder, cx| ws::open_anywhere(true, cx));
    cx.on_action(|a: &OpenRecent, cx| crate::recent::open(a.path.clone(), cx));
    cx.on_action(|_: &ClearRecent, cx| crate::recent::clear(cx));
    cx.on_action(|_: &OpenSettings, cx| crate::settings::open(cx));
    // A Workspace chooses the Appearance (closing its Ribbon's overlay);
    // with no window, or a dialog over one, the app does.
    cx.on_action(|_: &ribbon::AppearanceSystem, cx| AppearanceSetting::System.choose(cx));
    cx.on_action(|_: &ribbon::AppearanceLight, cx| AppearanceSetting::Light.choose(cx));
    cx.on_action(|_: &ribbon::AppearanceDark, cx| AppearanceSetting::Dark.choose(cx));
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    // Minimize and Zoom are a Workspace's: with no window they are off.
    if cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("alt-cmd-h", HideOthers, None),
            KeyBinding::new("cmd-m", Minimize, None),
        ]);
        sync(MenuState::default(), cx);
        // The last window gone: no Document's state to check.
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                sync(MenuState::default(), cx);
            }
        })
        .detach();
    }
}

/// What the View menu checks: the focused window's state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MenuState {
    /// The active Document's View Mode; `None` with no Document.
    pub(crate) mode: Option<ViewMode>,
    pub(crate) focus_mode: bool,
    /// The File Tree is shown (a window without a Folder has none).
    pub(crate) tree: bool,
    pub(crate) outline: bool,
    /// The user's Appearance; `None` with no window to say.
    pub(crate) appearance: Option<crate::appearance::AppearanceSetting>,
}

/// The state the menu bar was last built with.
#[derive(Default)]
struct Shown(Option<MenuState>);

impl Global for Shown {}

/// Show `state` in the menu bar: on macOS it is rebuilt, only if `state`
/// differs from what it shows. The active window's Workspace calls this
/// each time it renders.
pub(crate) fn sync(state: MenuState, cx: &mut App) {
    let shown = &mut cx.default_global::<Shown>().0;
    if *shown == Some(state) {
        return;
    }
    *shown = Some(state);
    if cfg!(target_os = "macos") {
        cx.set_menus(menus(&state, crate::recent::list(cx)));
    }
}

/// Build the menu bar again: the recent files changed. Nothing to do
/// before it is first built.
pub(crate) fn rebuild(cx: &mut App) {
    let state = cx.try_global::<Shown>().and_then(|s| s.0);
    if let Some(state) = state.filter(|_| cfg!(target_os = "macos")) {
        cx.set_menus(menus(&state, crate::recent::list(cx)));
    }
}

/// The state the menu bar shows, if it has been built.
#[cfg(test)]
pub(crate) fn shown(cx: &App) -> Option<MenuState> {
    cx.try_global::<Shown>().and_then(|s| s.0)
}

/// An item running `action`, named `name`.
fn item(name: &str, action: Box<dyn Action>) -> MenuItem {
    MenuItem::Action {
        name: name.to_string().into(),
        action,
        os_action: None,
        checked: false,
        disabled: false,
    }
}

fn os(name: &str, action: impl Action, os_action: OsAction) -> MenuItem {
    MenuItem::os_action(name.to_string(), action, os_action)
}

/// Open Recent: the files and Folders opened last, and a way to forget
/// them.
fn recent_menu(recent: &[Recent]) -> Menu {
    let mut items: Vec<MenuItem> = recent
        .iter()
        .map(|r| {
            let path = r.path.clone();
            item(&r.label(), Box::new(OpenRecent { path }))
        })
        .collect();
    if !items.is_empty() {
        items.push(MenuItem::separator());
    }
    items.push(MenuItem::Action {
        name: "Clear Recent".into(),
        action: Box::new(ClearRecent),
        os_action: None,
        checked: false,
        disabled: recent.is_empty(),
    });
    Menu::new("Open Recent").items(items)
}

/// The File menu's items: on macOS the File menu, elsewhere the start of
/// the Ribbon's File menu.
fn file_items(recent: &[Recent]) -> Vec<MenuItem> {
    vec![
        item("New File", Box::new(ws::NewFile)),
        item("New Window", Box::new(ws::NewWindow)),
        item("Open File…", Box::new(ws::OpenFile)),
        item("Open Folder…", Box::new(ws::OpenFolder)),
        MenuItem::submenu(recent_menu(recent)),
        MenuItem::separator(),
        item("Save", Box::new(Save)),
        item("Save As…", Box::new(SaveAs)),
        MenuItem::separator(),
        item("Close Tab", Box::new(ws::CloseTab)),
    ]
}

/// The Ribbon's File menu on Windows and Linux: the file commands, then
/// About and Quit (macOS has these in its app menu).
pub(crate) fn file_menu(recent: &[Recent]) -> Vec<MenuItem> {
    let mut items = file_items(recent);
    items.extend([
        MenuItem::separator(),
        item("Settings…", Box::new(OpenSettings)),
        item("About MarkAround", Box::new(About)),
        item("Quit", Box::new(Quit)),
    ]);
    items
}

fn edit_menu() -> Menu {
    Menu::new("Edit").items([
        os("Undo", Undo, OsAction::Undo),
        os("Redo", Redo, OsAction::Redo),
        MenuItem::separator(),
        os("Cut", Cut, OsAction::Cut),
        os("Copy", Copy, OsAction::Copy),
        item("Copy Code Block", Box::new(CopyCodeBlock)),
        item("Copy Diagram as PNG", Box::new(CopyDiagramPng)),
        item("Copy Diagram as SVG", Box::new(CopyDiagramSvg)),
        os("Paste", crate::Paste, OsAction::Paste),
        item("Paste as Plain Text", Box::new(crate::PasteAsPlainText)),
        os("Select All", SelectAll, OsAction::SelectAll),
        MenuItem::separator(),
        item("Find…", Box::new(crate::find_bar::Find)),
        item("Find and Replace…", Box::new(crate::find_bar::FindReplace)),
        item("Find Next", Box::new(crate::find_bar::FindNext)),
        item("Find Previous", Box::new(crate::find_bar::FindPrevious)),
        item("Search in Folder…", Box::new(crate::overlay::SearchFolder)),
    ])
}

/// Format: the Home tab's commands (the heading dropdown as a submenu),
/// Link, and Table Tools as a submenu.
fn format_menu() -> Menu {
    let home = |buttons: &[ribbon::HomeButton]| {
        buttons
            .iter()
            .map(|b| item(b.label, (b.action)()))
            .collect::<Vec<_>>()
    };
    let headings = Menu::new("Heading").items(
        ribbon::HEADING_LEVELS.map(|l| item(ribbon::heading_label(l), ribbon::heading_action(l))),
    );
    let mut table = vec![];
    for (i, (_, _, buttons)) in ribbon::TABLE_GROUPS.iter().enumerate() {
        if i > 0 {
            table.push(MenuItem::separator());
        }
        table.extend(buttons.iter().map(|b| item(b.label, (b.action)())));
    }
    let mut items = home(ribbon::FONT_BUTTONS);
    items.extend([
        MenuItem::separator(),
        item("Link…", Box::new(ribbon::InsertLink)),
        MenuItem::separator(),
        MenuItem::submenu(headings),
    ]);
    for b in ribbon::PARAGRAPH_BUTTONS {
        items.push(item(b.label, (b.action)()));
        if b.label == "Blockquote" {
            items.push(MenuItem::submenu(Menu::new("Alert").items(
                Alert::ALL.map(|a| item(ribbon::alert_label(a), ribbon::alert_action(a))),
            )));
        }
    }
    items.extend([
        MenuItem::separator(),
        MenuItem::submenu(Menu::new("Table").items(table)),
    ]);
    Menu::new("Format").items(items)
}

/// Insert: the Insert tab's commands, in its order.
fn insert_menu() -> Menu {
    let mut items = vec![
        item("Table", Box::new(ribbon::InsertTable)),
        item(ribbon::CSV_TO_TABLE.label, (ribbon::CSV_TO_TABLE.action)()),
    ];
    for (_, _, buttons) in ribbon::INSERT_GROUPS {
        items.push(MenuItem::separator());
        for b in *buttons {
            items.push(item(b.label, (b.action)()));
            if b.label == "Horizontal Rule" {
                items.push(item("Code Block", Box::new(ribbon::InsertCodeBlock)));
                items.push(item("Diagram", Box::new(ribbon::InsertDiagram)));
            }
        }
    }
    Menu::new("Insert").items(items)
}

/// View: the View tab's commands, the panes', the Ribbon's Display Modes
/// and KeyTips, the Appearance, and the overlays. Each View Mode item
/// shows that mode (staying in it when already there) and is checked
/// while it is on; the panes' and Focus Mode's toggles are checked while
/// shown or on, and the user's Appearance is checked.
fn view_menu(state: &MenuState) -> Menu {
    let mode = |name: &str, action: Box<dyn Action>, m: ViewMode| {
        item(name, action).checked(state.mode == Some(m))
    };
    let mut display: Vec<MenuItem> = DisplayMode::ALL
        .iter()
        .map(|m| item(m.command_label(), m.action()))
        .collect();
    display.extend([
        item(
            "Next Ribbon Display Mode",
            Box::new(ribbon::CycleRibbonDisplayMode),
        ),
        MenuItem::separator(),
        item("Show KeyTips", Box::new(ribbon::ShowKeyTips)),
    ]);
    let appearance: Vec<MenuItem> = crate::appearance::AppearanceSetting::ALL
        .iter()
        .map(|a| item(a.label(), a.action()).checked(state.appearance == Some(*a)))
        .collect();
    Menu::new("View").items([
        mode(
            "Live Preview",
            Box::new(ribbon::ShowLivePreview),
            ViewMode::Live,
        ),
        mode(
            "Source Mode",
            Box::new(ribbon::ShowSourceMode),
            ViewMode::Source,
        ),
        mode(
            "Reading Mode",
            Box::new(ribbon::ShowReadingMode),
            ViewMode::Reading,
        ),
        MenuItem::separator(),
        item("File Tree", Box::new(ribbon::ToggleFileTree)).checked(state.tree),
        item("Focus File Tree", Box::new(ws::FocusFileTree)),
        item("Outline", Box::new(ribbon::ToggleOutline)).checked(state.outline),
        item("Focus Mode", Box::new(ribbon::ToggleFocusMode)).checked(state.focus_mode),
        item("Wrap Code Block", Box::new(crate::edit::WrapCodeBlock)),
        item("Open Diagram", Box::new(crate::edit::OpenDiagram)),
        MenuItem::separator(),
        item("Split Right", Box::new(ws::SplitRight)),
        item("Split Down", Box::new(ws::SplitDown)),
        item("Close Split", Box::new(ws::CloseSplit)),
        item("Focus Other Pane", Box::new(ws::FocusOtherPane)),
        item("Move Tab to Other Pane", Box::new(ws::MoveTabToOtherPane)),
        MenuItem::separator(),
        MenuItem::submenu(Menu::new("Ribbon").items(display)),
        MenuItem::submenu(Menu::new("Appearance").items(appearance)),
        MenuItem::separator(),
        item("Command Palette…", Box::new(crate::overlay::CommandPalette)),
        item("Go to File…", Box::new(crate::overlay::QuickSwitcher)),
    ])
}

/// The macOS menu bar, its View menu checking `state`, with `recent` in
/// its File menu.
pub(crate) fn menus(state: &MenuState, recent: &[Recent]) -> Vec<Menu> {
    vec![
        Menu::new("MarkAround").items([
            item("About MarkAround", Box::new(About)),
            MenuItem::separator(),
            item("Settings…", Box::new(OpenSettings)),
            item(
                "Install Command-Line Tool…",
                Box::new(crate::cli_install::InstallCommandLineTool),
            ),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            item("Hide MarkAround", Box::new(Hide)),
            item("Hide Others", Box::new(HideOthers)),
            item("Show All", Box::new(ShowAll)),
            MenuItem::separator(),
            item("Quit MarkAround", Box::new(Quit)),
        ]),
        Menu::new("File").items(file_items(recent)),
        edit_menu(),
        format_menu(),
        insert_menu(),
        view_menu(state),
        Menu::new("Window").items([
            item("Minimize", Box::new(Minimize)),
            item("Zoom", Box::new(Zoom)),
            MenuItem::separator(),
            item("Next Tab", Box::new(ws::NextTab)),
            item("Previous Tab", Box::new(ws::PrevTab)),
        ]),
        Menu::new("Help").items([
            item("Command Palette…", Box::new(crate::overlay::CommandPalette)),
            item("Show KeyTips", Box::new(ribbon::ShowKeyTips)),
            MenuItem::separator(),
            item("About MarkAround", Box::new(About)),
        ]),
    ]
}

/// Every item of `items` and their submenus: (name, Action, OS action).
#[cfg(test)]
pub(crate) fn flatten(items: &[MenuItem]) -> Vec<(String, Box<dyn Action>, Option<OsAction>)> {
    let mut out = vec![];
    for i in items {
        match i {
            MenuItem::Action {
                name,
                action,
                os_action,
                ..
            } => out.push((name.to_string(), action.boxed_clone(), *os_action)),
            MenuItem::Submenu(m) => out.extend(flatten(&m.items)),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{flatten, menus, MenuState};
    use crate::live::ViewMode;

    use gpui_kit::{MenuItem, OsAction, TestAppContext};
    use std::collections::BTreeSet;

    fn all() -> Vec<(String, String, Option<OsAction>)> {
        menus(&MenuState::default(), &[])
            .iter()
            .flat_map(|m| flatten(&m.items))
            .map(|(n, a, o)| (n, a.name().to_string(), o))
            .collect()
    }

    /// The menu bar offers every Ribbon command and every Command Palette
    /// command of the Editor and the window, by the same Action, and the
    /// Edit menu's are the OS's edit actions.
    #[test]
    fn the_menus_hold_every_command() {
        let all = all();
        let names: BTreeSet<&str> = all.iter().map(|a| a.1.as_str()).collect();
        let ribbon = crate::ribbon::FONT_BUTTONS
            .iter()
            .chain(crate::ribbon::PARAGRAPH_BUTTONS)
            .map(|b| (b.action)())
            .chain(
                crate::ribbon::TABLE_GROUPS
                    .iter()
                    .flat_map(|g| g.2.iter())
                    .map(|b| (b.action)()),
            )
            .chain(
                crate::ribbon::INSERT_GROUPS
                    .iter()
                    .flat_map(|g| g.2.iter())
                    .map(|b| (b.action)()),
            )
            .chain(crate::ribbon::HEADING_LEVELS.map(crate::ribbon::heading_action))
            .chain(markaround_syntax::decorate::Alert::ALL.map(crate::ribbon::alert_action))
            .chain(crate::edit::edit_commands().map(|c| c.1));
        for a in ribbon {
            assert!(names.contains(a.name()), "{} is in no menu", a.name());
        }
        for a in [
            "Save",
            "SaveAs",
            "NewFile",
            "NewWindow",
            "OpenFile",
            "OpenFolder",
            "CloseTab",
            "OpenSettings",
            "InsertTable",
            "CsvToTable",
            "InsertCodeBlock",
            "InsertDiagram",
            "ShowSourceMode",
            "ShowReadingMode",
            "ShowLivePreview",
            "ToggleFileTree",
            "ToggleOutline",
            "ToggleFocusMode",
            "SplitRight",
            "SplitDown",
            "CloseSplit",
            "RibbonHidden",
            "ShowKeyTips",
            "AppearanceSystem",
            "AppearanceLight",
            "AppearanceDark",
            "CommandPalette",
            "Quit",
            "About",
        ] {
            let a = format!("markaround::{a}");
            assert!(names.contains(a.as_str()), "{a} is in no menu");
        }
        let os: Vec<(&str, OsAction)> = all
            .iter()
            .filter_map(|a| Some((a.0.as_str(), a.2?)))
            .collect();
        assert!(os.contains(&("Cut", OsAction::Cut)));
        assert!(os.contains(&("Copy", OsAction::Copy)));
        assert!(os.contains(&("Paste", OsAction::Paste)));
        assert!(os.contains(&("Select All", OsAction::SelectAll)));
        assert!(os.contains(&("Undo", OsAction::Undo)));
        assert!(os.contains(&("Redo", OsAction::Redo)));
        let titles: Vec<String> = menus(&MenuState::default(), &[])
            .iter()
            .map(|m| m.name.to_string())
            .collect();
        assert_eq!(
            titles,
            [
                "MarkAround",
                "File",
                "Edit",
                "Format",
                "Insert",
                "View",
                "Window",
                "Help"
            ]
        );
    }

    /// The names of the items `menus(state, &[])` checks.
    fn checked(state: &MenuState) -> Vec<String> {
        fn walk(items: &[MenuItem], out: &mut Vec<String>) {
            for i in items {
                match i {
                    MenuItem::Action {
                        name,
                        checked: true,
                        ..
                    } => out.push(name.to_string()),
                    MenuItem::Submenu(m) => walk(&m.items, out),
                    _ => {}
                }
            }
        }
        let mut out = vec![];
        for m in menus(state, &[]) {
            walk(&m.items, &mut out);
        }
        out
    }

    /// The View menu checks the active View Mode and the panes and Focus
    /// Mode that are on, and nothing else.
    #[test]
    fn the_view_menu_checks_the_state() {
        assert!(checked(&MenuState::default()).is_empty());
        for (mode, name) in [
            (ViewMode::Live, "Live Preview"),
            (ViewMode::Source, "Source Mode"),
            (ViewMode::Reading, "Reading Mode"),
        ] {
            let state = MenuState {
                mode: Some(mode),
                ..MenuState::default()
            };
            assert_eq!(checked(&state), [name]);
        }
        let state = MenuState {
            mode: Some(ViewMode::Source),
            focus_mode: true,
            tree: true,
            outline: true,
            appearance: Some(crate::appearance::AppearanceSetting::Dark),
        };
        assert_eq!(
            checked(&state),
            ["Source Mode", "File Tree", "Outline", "Focus Mode", "Dark"]
        );
    }

    /// The menu bar is rebuilt only when the state it shows changes.
    #[gpui_kit::test]
    fn sync_records_the_state_shown(cx: &mut TestAppContext) {
        let state = MenuState {
            mode: Some(ViewMode::Reading),
            ..MenuState::default()
        };
        cx.update(|cx| {
            assert_eq!(super::shown(cx), None);
            super::sync(state, cx);
            assert_eq!(super::shown(cx), Some(state));
            super::sync(MenuState::default(), cx);
            assert_eq!(super::shown(cx), Some(MenuState::default()));
        });
    }

    /// View → Appearance works with no window open (macOS keeps running):
    /// the app chooses it.
    #[gpui_kit::test]
    fn the_appearance_items_work_with_no_window(cx: &mut TestAppContext) {
        use crate::appearance::{self, Appearance, AppearanceSetting};
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("settings.conf");
        crate::ribbon::init_for_tests(cx);
        cx.update(|cx| {
            cx.set_global(crate::settings::UserSettings::load(Some(path.clone())));
            super::init(cx);
            assert!(cx.windows().is_empty());
            for a in AppearanceSetting::ALL {
                assert!(cx.is_action_available(&*a.action()), "{a:?}");
            }
            cx.dispatch_action(&*AppearanceSetting::Dark.action());
            assert_eq!(AppearanceSetting::current(cx), AppearanceSetting::Dark);
            assert_eq!(appearance::appearance(), Appearance::Dark);
            cx.dispatch_action(&*AppearanceSetting::System.action());
            assert_eq!(appearance::appearance(), Appearance::Light);
        });
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("appearance = system"), "{saved}");
    }

    /// A menu item runs its command as the platform runs it: an Action
    /// dispatched to the app, which reaches the focused Document.
    #[gpui_kit::test]
    fn a_menu_item_runs_its_command_on_the_focused_document(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.md");
        std::fs::write(&p, "word\n").unwrap();
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        let (ws, mut cx) = crate::test_support::open_workspace(cx, None, vec![p]);
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        let focus = e.read_with(&cx, |e, _| e.view.focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        e.update(&mut cx, |e, _| e.move_to(2, false, false));
        let menu = |name: &str| {
            menus(&MenuState::default(), &[])
                .iter()
                .flat_map(|m| flatten(&m.items))
                .find(|i| i.0 == name)
                .unwrap()
                .1
        };
        for name in ["Bold", "Select All"] {
            let a = menu(name);
            cx.update(|window, cx| window.dispatch_action(a, cx));
            cx.run_until_parked();
        }
        assert_eq!(e.read_with(&cx, |e, _| e.buffer.text()), "**word**\n");
        assert_eq!(
            e.read_with(&cx, |e, _| (e.view.anchor, e.view.caret)),
            (0, 9)
        );
        // Choosing a View Mode twice keeps it, and the menu checks it.
        for (name, mode) in [
            ("Reading Mode", ViewMode::Reading),
            ("Source Mode", ViewMode::Source),
            ("Live Preview", ViewMode::Live),
        ] {
            for _ in 0..2 {
                let a = menu(name);
                cx.update(|window, cx| window.dispatch_action(a, cx));
                cx.run_until_parked();
                assert_eq!(e.read_with(&cx, |e, _| e.view.mode), mode, "{name}");
            }
            let state = ws.read_with(&cx, |ws, cx| ws.menu_state(cx));
            assert_eq!(state.mode, Some(mode));
            let modes: Vec<String> = checked(&state)
                .into_iter()
                .filter(|n| n.ends_with("Mode") || n == "Live Preview")
                .collect();
            assert_eq!(modes, [name]);
        }
        let a = menu("Focus Mode");
        cx.update(|window, cx| window.dispatch_action(a, cx));
        cx.run_until_parked();
        let state = ws.read_with(&cx, |ws, cx| ws.menu_state(cx));
        assert!(state.focus_mode);
        assert!(checked(&state).contains(&"Focus Mode".to_string()));
        let a = menu("New File");
        cx.update(|window, cx| window.dispatch_action(a, cx));
        cx.run_until_parked();
        assert_eq!(ws.read_with(&cx, |ws, _| ws.editors().count()), 2);
    }
}
