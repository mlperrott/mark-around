//! The Ribbon (PRD 4.5), and the GPUI Actions behind it: the Home tab, the
//! Insert tab (`insert.rs`), the View tab (View Modes, the file tree, Focus
//! mode, split panes), and the Table Tools Contextual Tab, shown last, only
//! while the caret is in a table, so the other tabs never shift. Each button
//! dispatches the same Action as its shortcut, to the active Editor (the
//! file tree's and the panes' go on up to the Workspace); the Editor runs
//! the command as one undo step of minimal text edits
//! (`markaround_syntax::commands`, ADR-0002), or for Table Tools as one
//! Structural Table Edit (`structure.rs`). In Reading Mode every editing
//! button is off; the View tab stays on.
//!
//! Live state: the Ribbon observes the active Editor. Whenever the Editor
//! notifies (an edit, a caret move), and before the frame is drawn, the
//! Ribbon asks it for the `ActiveFormatFlags` at its selection (cached per
//! selection and dropped on every edit). The Ribbon is a cached view and
//! re-renders only when the flags change.
//!
//! How much of it shows is the user's Ribbon Display Mode (`display.rs`),
//! and KeyTips (`keytips.rs`) badge its tabs and buttons for use without
//! a mouse.

use crate::appearance::AppearanceSetting;
use crate::live::ViewMode;
use crate::structure::{TableCommand, TableState};
use crate::Editor;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::toolbar::{Toolbar, ToolbarGroup};
use gpui_kit::component::{Disableable as _, Icon, Selectable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use markaround_syntax::alerts;
use markaround_syntax::commands::{self, Command};
use markaround_syntax::decorate::Alert;
use markaround_syntax::format::{ActiveFormatFlags as F, BlockFormat};
use markaround_syntax::BlockKind;
use markaround_table::Align;
use std::borrow::Cow;

mod actions;
mod buttons;
mod display;
mod file_menu;
mod format;
mod keytips;
mod palette;
mod pickers;

pub(crate) use actions::{
    bind_keys, default_keytips_shortcut, on_actions, on_workspace_actions, rebind_keytips,
};
use buttons::*;
pub(crate) use buttons::{
    alert_action, alert_label, heading_action, heading_label, HomeButton, CSV_TO_TABLE,
    FONT_BUTTONS, HEADING_LEVELS, INSERT_GROUPS, PARAGRAPH_BUTTONS, TABLE_GROUPS,
};
pub(crate) use display::DisplayMode;
pub(crate) use format::FormatCache;
pub(crate) use keytips::watch_alt;

actions!(
    markaround,
    [
        Bold,
        Italic,
        Strikethrough,
        InlineCode,
        ClearFormatting,
        Paragraph,
        Heading1,
        Heading2,
        Heading3,
        Heading4,
        Heading5,
        Heading6,
        Blockquote,
        AlertNote,
        AlertTip,
        AlertImportant,
        AlertWarning,
        AlertCaution,
        BulletedList,
        NumberedList,
        TaskList,
        Indent,
        Outdent,
        InsertTable,
        InsertRowAbove,
        InsertRowBelow,
        InsertColumnLeft,
        InsertColumnRight,
        DeleteRow,
        DeleteColumn,
        DeleteTable,
        AlignColumnLeft,
        AlignColumnCenter,
        AlignColumnRight,
        SortAscending,
        SortDescending,
        CsvToTable,
        InsertLink,
        InsertImage,
        InsertRule,
        InsertFootnote,
        InsertCodeBlock,
        InsertDiagram,
        InsertInlineMath,
        InsertMathBlock,
        ToggleSourceMode,
        ToggleReadingMode,
        // One View Mode from any other, staying in it if already there:
        // the View menu's (the toggles lead back to Live Preview, but a
        // menu item names one mode).
        ShowLivePreview,
        ShowSourceMode,
        ShowReadingMode,
        ToggleFocusMode,
        ToggleFileTree,
        ToggleOutline,
        // Ribbon Display Modes (`display.rs`).
        RibbonCompact,
        RibbonClassic,
        RibbonCollapsed,
        RibbonHidden,
        CycleRibbonDisplayMode,
        // The Appearance (`appearance.rs`): the system's, or always Light
        // or Dark.
        AppearanceSystem,
        AppearanceLight,
        AppearanceDark,
        // KeyTips (`keytips.rs`): the shortcut, a lone Alt, and Escape
        // while the Ribbon has the keyboard.
        ShowKeyTips,
        KeyTipsAlt,
        RibbonEscape
    ]
);

/// The Ribbon's height in Compact mode: one row.
const RIBBON_H: f32 = 34.0;

assets::icon_assets!(
    RibbonIcons,
    [
        Bold,
        Italic,
        Strikethrough,
        Code,
        RemoveFormatting,
        TextQuote,
        MessageSquareWarning,
        List,
        ListOrdered,
        ListTodo,
        ListIndentIncrease,
        ListIndentDecrease,
        Table,
        BetweenHorizontalStart,
        BetweenHorizontalEnd,
        BetweenVerticalStart,
        BetweenVerticalEnd,
        Rows2,
        Columns2,
        ListX,
        Trash,
        TextAlignStart,
        TextAlignCenter,
        TextAlignEnd,
        ArrowDownAZ,
        ArrowDownZA,
        FileSpreadsheet,
        Link,
        Image,
        SeparatorHorizontal,
        Superscript,
        SquareCode,
        Workflow,
        DollarSign,
        Sigma,
        FilePenLine,
        CodeXml,
        BookOpen,
        PanelLeft,
        PanelRightClose,
        TableOfContents,
        Focus,
        SunMoon,
        ChevronsRight
    ]
);

/// The app's SVG icons: the Critter (`about.rs`), the Ribbon's, then
/// gpui-kit's own component icons.
pub(crate) struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == crate::about::CRITTER_PATH {
            return Ok(Some(Cow::Borrowed(crate::about::CRITTER_SVG)));
        }
        if let Some(bytes) = RibbonIcons.load(path)? {
            return Ok(Some(bytes));
        }
        assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = assets::Assets.list(path)?;
        paths.extend(RibbonIcons.list(path)?);
        if crate::about::CRITTER_PATH.starts_with(path) {
            paths.push(crate::about::CRITTER_PATH.into());
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// The Ribbon's tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RibbonTab {
    Home,
    Insert,
    View,
    /// Table Tools, the Contextual Tab: only while the caret is in a table.
    Table,
}

/// The Ribbon, in Compact mode: one row, its tabs then the open tab's
/// buttons.
pub(crate) struct Ribbon {
    flags: F,
    /// An editable Document is active: not read-only, not in Reading Mode.
    enabled: bool,
    /// A Document is active, editable or not: the View tab works.
    has_editor: bool,
    /// The active Document's View Mode, and whether Focus mode is on.
    mode: ViewMode,
    focus_mode: bool,
    /// The Folder tree: `None` without a Folder (a Loose Document's
    /// window), else whether it is shown. Set by the Workspace.
    tree: Option<bool>,
    /// The editor area is split into two panes. Set by the Workspace.
    split: bool,
    /// The Outline panel is shown. Set by the Workspace.
    outline: bool,
    /// The code block button's language list is open.
    pub(crate) lang_open: bool,
    /// Its free-text language field, made on first render (it needs the
    /// window), and the subscription to its Enter.
    lang_input: Option<(Entity<InputState>, Subscription)>,
    /// The diagram button's list of types is open.
    diagram_open: bool,
    /// The table at the caret, while it is in one: Table Tools shows, and
    /// the Home tab's block commands are off (they would break the table).
    table: Option<TableState>,
    /// CSV/TSV to Table has tabular text to convert at the selection.
    convertible: bool,
    tab: RibbonTab,
    /// The grid picker's highlighted size: rows (with the header), columns.
    pick: (usize, usize),
    /// The grid picker is open.
    pub(crate) picker_open: bool,
    /// The active Editor, for the grid picker (which has no Action of its
    /// own for each size).
    editor: Option<WeakEntity<Editor>>,
    /// The active Editor, which the buttons' Actions go to. Read when a
    /// button is clicked, so changing it needs no re-render.
    target: Option<FocusHandle>,
    /// The Editor being followed, and the observation that refreshes the
    /// flags whenever it notifies.
    watching: Option<(EntityId, Subscription)>,
    /// The user's Ribbon Display Mode, and the observation of their
    /// settings that keeps it current.
    display: DisplayMode,
    settings_sub: Option<Subscription>,
    /// The Collapsed overlay is open (on `tab`).
    overlay: bool,
    /// Where the tab strip was last drawn (Collapsed mode).
    strip_bounds: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    /// The open tab's commands do not all fit in the Ribbon: a button at
    /// their end opens them as an overlay (`display.rs`).
    cramped: bool,
    /// How wide those commands are, as last drawn in the Ribbon.
    bar_width: std::rc::Rc<std::cell::Cell<Pixels>>,
    keytips: keytips::KeyTips,
    /// The Ribbon's own focus, which has the keyboard while KeyTips show or
    /// the Collapsed overlay is open; where focus was before; and the
    /// subscription that ends KeyTips when focus leaves. Made on first
    /// render (it needs the window).
    focus: Option<FocusHandle>,
    prev_focus: Option<FocusHandle>,
    blur_sub: Option<Subscription>,
    /// The keyboard went from the Ribbon to a menu or field inside it (a
    /// dropdown, the Display Options): the Hidden Ribbon stays revealed
    /// while it is there. Cleared, with the subscriptions that watch it,
    /// when focus leaves the Ribbon or comes back to it.
    inner_focus: bool,
    inner_subs: Vec<Subscription>,
    activation_sub: Option<Subscription>,
    /// Alt is held, and a click was made while it was, so its release is
    /// not a lone Alt (`keytips::watch_alt`).
    alt_down: bool,
    alt_spoiled: bool,
    /// The active Document's `Buffer::revision` as last seen.
    revision: Option<u64>,
    /// The File menu, while it is open (`file_menu.rs`).
    file_menu: Option<file_menu::FileMenu>,
}

/// A `Button`'s accessibility state that it has no builder for.
struct Aria<'a>(&'a mut Button);

impl InteractiveElement for Aria<'_> {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.0.interactivity()
    }
}

impl StatefulInteractiveElement for Aria<'_> {}

/// The line under the open tab and the current View Mode: the shade of a
/// pressed button alone is hard to see, above all in dark.
fn current_mark() -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .h(px(2.))
        .rounded(px(1.))
        .bg(crate::appearance::current().accent)
}

/// A menu button's caret, dimmed with the button: gpui-kit's own keeps
/// the colour of a button that is on.
fn with_caret(b: Button, on: bool) -> Button {
    if on {
        b.dropdown_caret(true)
    } else {
        b.child(Icon::new(assets::IconName::ChevronDown))
    }
}

impl Ribbon {
    pub(crate) fn new() -> Self {
        Self {
            flags: F::NONE,
            enabled: false,
            has_editor: false,
            mode: ViewMode::Live,
            focus_mode: false,
            tree: None,
            split: false,
            outline: false,
            lang_open: false,
            diagram_open: false,
            lang_input: None,
            table: None,
            convertible: false,
            tab: RibbonTab::Home,
            pick: (1, 1),
            picker_open: false,
            editor: None,
            target: None,
            watching: None,
            display: DisplayMode::default(),
            settings_sub: None,
            overlay: false,
            strip_bounds: Default::default(),
            cramped: false,
            bar_width: Default::default(),
            keytips: Default::default(),
            focus: None,
            prev_focus: None,
            blur_sub: None,
            inner_focus: false,
            inner_subs: vec![],
            activation_sub: None,
            alt_down: false,
            alt_spoiled: false,
            revision: None,
            file_menu: None,
        }
    }

    /// Follow `editor`, the window's active one. Called on every Workspace
    /// render; only a change of Editor does anything. The first look at a
    /// new Editor is deferred until the frame being drawn is done, since a
    /// notify during the draw would not reach this cached view.
    pub(crate) fn follow(
        this: &Entity<Self>,
        editor: Option<&Entity<Editor>>,
        window: &Window,
        cx: &mut App,
    ) {
        Self::follow_display(this, window, cx);
        let id = editor.map(|e| e.entity_id());
        if this.read(cx).watching.as_ref().map(|w| w.0) == id {
            return;
        }
        let editor = editor.cloned();
        this.update(cx, |r, cx| {
            // Another Document: the overlay, KeyTips and the File menu
            // (its Save, Close Tab) were for the last. The keyboard is
            // already on the new one.
            if r.overlay || !r.keytips.is_off() || r.file_menu.is_some() {
                r.overlay = false;
                r.keytips = keytips::KeyTips::Off;
                r.file_menu = None;
                cx.notify();
            }
            r.watching = editor.as_ref().map(|e| {
                let sub = cx.observe(e, |r, e, cx| r.refresh(Some(&e), cx));
                (e.entity_id(), sub)
            });
        });
        let this = this.downgrade();
        cx.defer(move |cx| {
            // Gone if the window closed meanwhile.
            let _ = this.update(cx, |r, cx| r.refresh(editor.as_ref(), cx));
        });
    }

    /// Show the state of `editor`, re-rendering only if the flags, the
    /// enabled state or the table at the caret changed. Whether CSV/TSV
    /// to Table can run is read only while the Insert tab, its home, is
    /// showing.
    pub(crate) fn refresh(&mut self, editor: Option<&Entity<Editor>>, cx: &mut Context<Self>) {
        let insert = self.tab == RibbonTab::Insert;
        let (flags, enabled, table, convertible, view, target, revision) = match editor {
            Some(e) => e.update(cx, |e, _| {
                let enabled = !e.locked();
                // Reading Mode shows tables rendered, with no caret in a
                // cell to edit: no Table Tools there.
                let table = match e.view.mode {
                    ViewMode::Reading => None,
                    _ => e.table_state(),
                };
                (
                    e.format_flags(),
                    enabled,
                    table,
                    enabled && insert && e.can_convert_to_table(),
                    (true, e.view.mode, e.view.focus_mode),
                    Some(e.view.focus.clone()),
                    Some(e.buffer.revision()),
                )
            }),
            None => (
                F::NONE,
                false,
                None,
                false,
                (false, ViewMode::Live, false),
                None,
                None,
            ),
        };
        // A command run from a menu in the Collapsed overlay (a heading
        // level) closes it, as one run from a button does.
        if std::mem::replace(&mut self.revision, revision) != revision && self.overlay {
            self.overlay = false;
            cx.notify();
        }
        self.target = target;
        self.editor = editor.map(|e| e.downgrade());
        let now = (flags, enabled, table, convertible, view);
        let was = (
            self.flags,
            self.enabled,
            self.table,
            self.convertible,
            (self.has_editor, self.mode, self.focus_mode),
        );
        if was != now {
            self.flags = flags;
            self.enabled = enabled;
            self.table = table;
            self.convertible = convertible;
            (self.has_editor, self.mode, self.focus_mode) = view;
            if table.is_none() && self.tab == RibbonTab::Table {
                self.tab = RibbonTab::Home;
                self.clear_keytip_prefix();
            }
            // Table Tools came or went: a typed `J` may start no badge.
            if table.is_some() != was.2.is_some() {
                if let keytips::KeyTips::Tabs(_) = self.keytips {
                    self.clear_keytip_prefix();
                }
            }
            // The pickers' triggers are disabled with the rest.
            if !enabled {
                self.picker_open = false;
                self.lang_open = false;
                self.diagram_open = false;
            }
            cx.notify();
        }
    }

    /// Tell the Ribbon whether the editor area is split.
    pub(crate) fn set_split(&mut self, split: bool, cx: &mut Context<Self>) {
        if self.split != split {
            self.split = split;
            cx.notify();
        }
    }

    /// Show the window's Folder tree state (see `tree`).
    pub(crate) fn set_tree(&mut self, tree: Option<bool>, cx: &mut Context<Self>) {
        if self.tree != tree {
            self.tree = tree;
            cx.notify();
        }
    }

    /// Show whether the window's Outline panel is shown.
    pub(crate) fn set_outline(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.outline != shown {
            self.outline = shown;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn outline_shown(&self) -> bool {
        self.outline
    }

    #[cfg(test)]
    pub(crate) fn view_state(&self) -> (bool, ViewMode, bool, Option<bool>) {
        (self.has_editor, self.mode, self.focus_mode, self.tree)
    }

    #[cfg(test)]
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    #[cfg(test)]
    pub(crate) fn table(&self) -> Option<TableState> {
        self.table
    }

    #[cfg(test)]
    pub(crate) fn convertible(&self) -> bool {
        self.convertible
    }

    #[cfg(test)]
    pub(crate) fn tab(&self) -> RibbonTab {
        self.tab
    }

    #[cfg(test)]
    pub(crate) fn pick(&self) -> (usize, usize) {
        self.pick
    }

    /// The language list's free-text field exists.
    #[cfg(test)]
    pub(crate) fn has_lang_input(&self) -> bool {
        self.lang_input.is_some()
    }

    pub(crate) fn show_tab(&mut self, tab: RibbonTab, cx: &mut Context<Self>) {
        if tab == RibbonTab::Table && self.table.is_none() {
            return;
        }
        if self.tab != tab {
            self.tab = tab;
            // Until its commands are drawn.
            self.cramped = false;
            self.clear_keytip_prefix();
            // The pickers belong to the Insert tab.
            self.picker_open = false;
            self.lang_open = false;
            self.diagram_open = false;
            if tab == RibbonTab::Insert {
                // Not kept up to date while the tab was hidden.
                let editor = self.editor.as_ref().and_then(WeakEntity::upgrade);
                self.refresh(editor.as_ref(), cx);
            }
            cx.notify();
        }
    }

    /// The Ribbon as a cached view: laid out at a fixed height and only
    /// re-rendered when `refresh` notifies it.
    ///
    /// Not cached while assistive technology is connected: GPUI does not
    /// replay a reused view's accessibility nodes, so a cached Ribbon
    /// would drop out of the tree on every frame it was not re-rendered
    /// (found by the Neon review).
    pub(crate) fn view(this: &Entity<Self>, window: &Window, cx: &App) -> AnyElement {
        let h = this.read(cx).height();
        if window.is_a11y_active() {
            return div()
                .w_full()
                .h(px(h))
                .flex_shrink_0()
                .child(this.clone())
                .into_any_element();
        }
        this.clone()
            .cached(StyleRefinement::default().w_full().h(px(h)).flex_shrink_0())
            .into_any_element()
    }

    #[cfg(test)]
    pub(crate) fn flags(&self) -> F {
        self.flags
    }

    /// Run `action` on the active Editor and give it the keyboard back,
    /// unless the action put focus somewhere itself (Split Right focuses
    /// the new pane; the Outline, shown, takes the keyboard). A command run
    /// closes KeyTips and the Collapsed overlay.
    fn dispatch(&mut self, action: &dyn Action, window: &mut Window, cx: &mut Context<Self>) {
        self.keytips = keytips::KeyTips::Off;
        self.close_overlay(false, window, cx);
        let prev = self.prev_focus.take();
        if let Some(t) = self.target.clone() {
            let before = window.focused(cx);
            t.dispatch_action(action, window, cx);
            if window.focused(cx) == before {
                window.focus(&t, cx);
            }
        } else {
            // No Document: the Workspace's own Actions (the file tree).
            window.dispatch_action(action.boxed_clone(), cx);
            if let Some(p) = prev {
                window.focus(&p, cx);
            }
        }
        cx.notify();
    }

    /// Whether a Home button is on: a block command in a table cell would
    /// break the table, and in a code block or Front Matter the inline
    /// commands do nothing (`Editor::try_command`).
    fn home_enabled(&self, b: &HomeButton) -> bool {
        let off = if b.block {
            self.table.is_some()
        } else {
            self.flags.contains(F::CODE_BLOCK)
        };
        self.enabled && !off
    }

    fn button(&self, b: &HomeButton, f: F, cx: &mut Context<Self>) -> Button {
        let action = (b.action)();
        let off = !self.home_enabled(b);
        self.face(Button::new(b.id).ghost(), b.icon, b.label)
            .accessibility_label(b.label)
            .tooltip_with_action(b.label, &*action, Some("Editor"))
            .when_some((b.active)(f), |b, on| b.selected(on).toggled(on))
            .disabled(off)
            .on_click(cx.listener(move |r, _, window, cx| r.dispatch(&*action, window, cx)))
    }

    fn table_button(&self, b: &TableButton, t: &TableState, cx: &mut Context<Self>) -> Button {
        let action = (b.action)();
        let icon =
            Icon::new(b.icon).when(b.turned, |i| i.rotate(Radians(std::f32::consts::FRAC_PI_2)));
        self.face(Button::new(b.id).ghost(), icon, b.label)
            .accessibility_label(b.label)
            .tooltip_with_action(b.label, &*action, Some("Editor"))
            .when_some((b.active)(t), |b, on| b.selected(on).toggled(on))
            .disabled(!self.enabled || !(b.enabled)(t))
            .on_click(cx.listener(move |r, _, window, cx| r.dispatch(&*action, window, cx)))
    }

    fn tab_button(
        &self,
        id: &'static str,
        label: &'static str,
        tab: RibbonTab,
        cx: &mut Context<Self>,
    ) -> Button {
        // In Collapsed mode only the open overlay's tab shows pressed.
        let on = self.tab == tab && (!self.display.overlays() || self.overlay);
        Button::new(id)
            .ghost()
            .label(label)
            .debug_selector(move || format!("ribbon-tab-{label}"))
            .accessibility_label(label)
            .role(Role::Tab)
            .selected(on)
            .when(on, |b| b.child(current_mark()))
            .map(|mut b| {
                // Only its side effect on `b` matters.
                let _ = Aria(&mut b).aria_selected(on);
                b
            })
            .when(self.display.overlays(), |b| {
                b.aria_expanded(self.overlay && self.tab == tab)
            })
            .on_click(cx.listener(move |r, _, window, cx| r.click_tab(tab, window, cx)))
    }

    /// A tab header with its KeyTip badge, while KeyTips show the tabs.
    fn tab_header(
        &self,
        id: &'static str,
        label: &'static str,
        tab: RibbonTab,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let b = self.tab_button(id, label, tab, cx);
        match self.tab_badge(tab) {
            Some(badge) => div().relative().child(b).child(badge).into_any_element(),
            None => b.into_any_element(),
        }
    }

    /// A plain command button: its Action is the one its shortcut runs.
    fn command_button(&self, b: &CommandButton, on: bool, cx: &mut Context<Self>) -> Button {
        let action = (b.action)();
        self.face(Button::new(b.id).ghost(), b.icon, b.label)
            .accessibility_label(b.label)
            .tooltip_with_action(b.label, &*action, Some("Editor"))
            .disabled(!on)
            .on_click(cx.listener(move |r, _, window, cx| r.dispatch(&*action, window, cx)))
    }

    /// The View tab's View Mode control: one button per mode, the current
    /// one pressed. Each dispatches the shortcut Action that leads to its
    /// mode from the current one.
    fn view_modes(&self, cx: &mut Context<Self>) -> ToolbarGroup {
        let mut g = ToolbarGroup::new("view-modes").label("View Modes");
        for (id, label, icon, mode) in VIEW_MODES {
            let current = self.mode == *mode;
            let action = mode_action(self.mode, *mode);
            let b = Button::new(*id).ghost();
            // Compact shows the icon and the name side by side.
            let b = if self.display == DisplayMode::Classic {
                self.face(b, *icon, label)
            } else {
                b.icon(Icon::new(*icon)).label(*label)
            };
            g = self.put(
                g,
                b.accessibility_label(mode.label())
                    .tooltip_with_action(mode.label(), &*action, Some("Editor"))
                    .selected(current)
                    .toggled(current)
                    .when(current, |b| b.child(current_mark()))
                    .disabled(!self.has_editor)
                    .on_click(cx.listener(move |r, _, window, cx| {
                        if !current {
                            r.dispatch(&*action, window, cx);
                        }
                    })),
                id,
            );
        }
        g
    }

    /// The View tab's other buttons: the file tree, the Outline and Focus
    /// mode.
    fn view_toggles(&self, cx: &mut Context<Self>) -> ToolbarGroup {
        let tree_label = if self.tree.is_some() {
            "File Tree"
        } else {
            "File Tree (open a Folder to use it)"
        };
        let tree = self
            .face(
                Button::new("file-tree").ghost(),
                assets::IconName::PanelLeft,
                "File Tree",
            )
            .accessibility_label("File Tree")
            .tooltip_with_action(tree_label, &ToggleFileTree, Some("Workspace"))
            .selected(self.tree == Some(true))
            .toggled(self.tree == Some(true))
            .disabled(self.tree.is_none())
            .on_click(cx.listener(|r, _, window, cx| r.dispatch(&ToggleFileTree, window, cx)));
        let outline = self
            .face(
                Button::new("outline").ghost(),
                assets::IconName::TableOfContents,
                "Outline",
            )
            .accessibility_label("Outline")
            .tooltip_with_action("Outline", &ToggleOutline, Some("Workspace"))
            .selected(self.outline && self.has_editor)
            .toggled(self.outline && self.has_editor)
            .disabled(!self.has_editor)
            .on_click(cx.listener(|r, _, window, cx| r.dispatch(&ToggleOutline, window, cx)));
        let focus = self
            .face(
                Button::new("focus-mode").ghost(),
                assets::IconName::Focus,
                "Focus Mode",
            )
            .accessibility_label("Focus Mode")
            .tooltip_with_action("Focus Mode", &ToggleFocusMode, Some("Editor"))
            .selected(self.focus_mode)
            .toggled(self.focus_mode)
            .disabled(!self.has_editor)
            .on_click(cx.listener(|r, _, window, cx| r.dispatch(&ToggleFocusMode, window, cx)));
        let g = ToolbarGroup::new("view-show").label("Show");
        let g = self.put(g, tree, "file-tree");
        let g = self.put(g, outline, "outline");
        self.put(g, focus, "focus-mode")
    }

    /// The Home tab's Alert: a menu of GitHub's five kinds. Its KeyTips run each one (`keytips.rs`).
    fn alert_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity().downgrade();
        let b = Button::new("alert").ghost();
        let icon = assets::IconName::MessageSquareWarning;
        let b = if self.display == DisplayMode::Classic {
            self.face(b, icon, "Alert")
        } else {
            // As the code block button (`pickers.rs`): room for the caret.
            b.child(Icon::new(icon))
        };
        b.map(|b| with_caret(b, self.alert_enabled()))
            .accessibility_label("Alert")
            .tooltip("Alert")
            .debug_selector(|| "ribbon-alert".into())
            .disabled(!self.alert_enabled())
            .dropdown_menu(move |mut menu, _, cx| {
                if let Some(t) = me.upgrade().and_then(|r| r.read(cx).target.clone()) {
                    menu = menu.action_context(t);
                }
                for a in Alert::ALL {
                    menu = menu.menu(alert_label(a), alert_action(a));
                }
                menu
            })
    }

    /// The View tab's Appearance: a menu of System, Light and Dark, the
    /// user's checked. Its KeyTips run each one (`keytips.rs`).
    fn view_appearance(&self, cx: &App) -> ToolbarGroup {
        let current = AppearanceSetting::current(cx);
        let label = format!("Appearance: {}", current.label());
        let b = Button::new("appearance").ghost();
        let b = if self.display == DisplayMode::Classic {
            self.face(b, assets::IconName::SunMoon, "Appearance")
        } else {
            b.icon(Icon::new(assets::IconName::SunMoon))
                .label(current.label())
        };
        let b = b
            .debug_selector(|| "ribbon-appearance".into())
            .dropdown_caret(true)
            .accessibility_label(label.clone())
            .tooltip(label)
            .dropdown_menu(move |mut menu, _, _| {
                for a in AppearanceSetting::ALL {
                    menu = menu.menu_with_check(a.label(), a == current, a.action());
                }
                menu
            });
        ToolbarGroup::new("view-appearance")
            .label("Appearance")
            .content(self.with_badge(b, "appearance"))
    }

    /// The View tab's split pane buttons.
    fn view_panes(&self, cx: &mut Context<Self>) -> ToolbarGroup {
        let mut g = ToolbarGroup::new("view-panes").label("Panes");
        for (id, label, icon, enabled) in [
            (
                "split-right",
                "Split Right",
                SPLIT_RIGHT_ICON,
                self.has_editor,
            ),
            ("split-down", "Split Down", SPLIT_DOWN_ICON, self.has_editor),
            (
                "close-split",
                "Close Split",
                assets::IconName::PanelRightClose,
                self.split,
            ),
        ] {
            let action = pane_action(id);
            let b = self
                .face(Button::new(id).ghost(), icon, label)
                .accessibility_label(label)
                .tooltip_with_action(label, &*action, Some("Workspace"))
                .disabled(!enabled)
                .on_click(cx.listener(move |r, _, window, cx| r.dispatch(&*action, window, cx)));
            g = self.put(g, b, id);
        }
        g
    }

    /// The open tab's commands, in groups.
    fn command_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Toolbar {
        // Classic mode's groups are set apart by their captions.
        let classic = self.display == DisplayMode::Classic;
        let sep = || {
            div()
                .w(px(1.))
                .h(px(if classic { 52. } else { 18. }))
                .mx_1()
                .bg(crate::appearance::current().border)
        };
        let mut bar = Toolbar::new("ribbon-tab");
        match (self.tab, self.table) {
            (RibbonTab::Table, Some(t)) => {
                for (i, (id, label, buttons)) in TABLE_GROUPS.iter().enumerate() {
                    let mut g = ToolbarGroup::new(*id).label(*label);
                    for b in *buttons {
                        g = self.put(g, self.table_button(b, &t, cx), b.id);
                    }
                    if i > 0 {
                        bar = bar.content(sep());
                    }
                    bar = bar.content(self.group(g, label));
                }
            }
            (RibbonTab::Insert, _) => {
                // CSV/TSV to Table sits here, not in Table Tools: that tab
                // shows only with the caret in a table, and the text to
                // convert is not one yet.
                let action = CSV_TO_TABLE.action;
                let convert = self
                    .face(
                        Button::new(CSV_TO_TABLE.id).ghost(),
                        CSV_TO_TABLE.icon,
                        "CSV to Table",
                    )
                    .accessibility_label(CSV_TO_TABLE.label)
                    .tooltip_with_action(CSV_TO_TABLE.label, &*action(), Some("Editor"))
                    .disabled(!self.enabled || !self.convertible)
                    .on_click(
                        cx.listener(move |r, _, window, cx| r.dispatch(&*action(), window, cx)),
                    );
                let tables = ToolbarGroup::new("tables")
                    .label("Tables")
                    .content(self.grid_picker(cx));
                let tables = self.put(tables, convert, CSV_TO_TABLE.id);
                bar = bar.content(self.group(tables, "Tables"));
                for (id, label, buttons) in INSERT_GROUPS {
                    let mut g = ToolbarGroup::new(*id).label(*label);
                    for b in *buttons {
                        g = self.put(g, self.command_button(b, self.enabled, cx), b.id);
                        if b.id == "insert-rule" {
                            g = g.content(self.language_picker(window, cx));
                            g = g.content(self.diagram_picker(cx));
                        }
                    }
                    bar = bar.content(sep()).content(self.group(g, label));
                }
            }
            (RibbonTab::View, _) => {
                let modes = self.view_modes(cx);
                let toggles = self.view_toggles(cx);
                let panes = self.view_panes(cx);
                let appearance = self.view_appearance(cx);
                bar = bar
                    .content(self.group(modes, "View Modes"))
                    .content(sep())
                    .content(self.group(toggles, "Show"))
                    .content(sep())
                    .content(self.group(panes, "Panes"))
                    .content(sep())
                    .content(self.group(appearance, "Appearance"));
            }
            _ => {
                let f = self.flags;
                let level = f.heading();
                let me = cx.entity().downgrade();
                let heading = Button::new("heading")
                    .ghost()
                    .label(heading_label(level))
                    .map(|b| with_caret(b, self.heading_enabled()))
                    .accessibility_label(format!("Heading level: {}", heading_label(level)))
                    .tooltip("Heading level")
                    .debug_selector(|| "ribbon-heading".into())
                    // Headings are block commands: not in a table cell.
                    .disabled(!self.heading_enabled())
                    .dropdown_menu(move |mut menu, _, cx| {
                        let (level, target) = me
                            .upgrade()
                            .map(|r| {
                                let r = r.read(cx);
                                (r.flags.heading(), r.target.clone())
                            })
                            .unwrap_or_default();
                        if let Some(t) = target {
                            menu = menu.action_context(t);
                        }
                        for l in HEADING_LEVELS {
                            menu = menu.menu_with_check(
                                heading_label(l),
                                l == level,
                                heading_action(l),
                            );
                        }
                        menu
                    });
                let mut font = ToolbarGroup::new("font").label("Font");
                for b in FONT_BUTTONS {
                    font = self.put(font, self.button(b, f, cx), b.id);
                }
                let heading = div()
                    .flex()
                    .items_center()
                    .child(self.with_badge(heading, "heading"));
                let mut paragraph = ToolbarGroup::new("paragraph")
                    .label("Paragraph")
                    .content(heading);
                // Two groups, so that a narrow overlay can wrap between them.
                let mut lists = ToolbarGroup::new("lists").label("Lists");
                for b in PARAGRAPH_BUTTONS {
                    let button = self.button(b, f, cx);
                    if b.id == "quote" {
                        paragraph = self
                            .put(paragraph, button, b.id)
                            .content(self.with_badge(self.alert_menu(cx), "alert"));
                    } else {
                        lists = self.put(lists, button, b.id);
                    }
                }
                bar = bar
                    .content(self.group(font, "Font"))
                    .content(sep())
                    .content(self.group(paragraph, "Paragraph"))
                    .content(sep())
                    .content(self.group(lists, "Lists"));
            }
        }
        bar
    }
}

impl Render for Ribbon {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focus = self.focus_handle(cx);
        if self.blur_sub.is_none() {
            // Focus leaving the Ribbon (a click anywhere, a dialog) ends
            // KeyTips; the keyboard is already where it went. Focus going
            // to a menu inside it ends them too, but leaves what is open,
            // the menu's Ribbon still shown (`inner_focus`).
            self.blur_sub = Some(cx.on_blur(&focus, window, |r, window, cx| {
                let inside = r
                    .focus
                    .as_ref()
                    .is_some_and(|f| f.contains_focused(window, cx));
                if inside {
                    r.focus_inside(cx);
                } else {
                    r.keytips_off(false, window, cx);
                }
            }));
            self.inner_subs = vec![
                cx.on_focus_out(&focus, window, |r, _, _, cx| {
                    r.inner_focus_done(cx);
                }),
                // Back from the menu, closed without a command: with nothing
                // else keeping the Hidden Ribbon shown, the keyboard goes
                // back where it was before KeyTips.
                cx.on_focus(&focus, window, |r, window, cx| {
                    if r.inner_focus_done(cx) && r.display == DisplayMode::Hidden && !r.revealed() {
                        r.restore_focus(window, cx);
                    }
                }),
            ];
            // Alt held across a change of window focus is Alt+Tab, not a
            // lone Alt.
            self.activation_sub = Some(cx.observe_window_activation(window, |r, window, _| {
                r.activation_changed(window);
            }));
        }
        // The tab strip: the File menu (not on macOS), the tabs, and Table
        // Tools last, only while the caret is in a table, so the tabs
        // before it never move.
        let tabs = div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .when(file_menu::shown(), |d| d.child(self.file_button(cx)))
            .child(
                div()
                    .id("ribbon-tabs")
                    .role(Role::TabList)
                    .aria_label("Ribbon tabs")
                    .flex()
                    .items_center()
                    .child(self.tab_header("tab-home", "Home", RibbonTab::Home, cx))
                    .child(self.tab_header("tab-insert", "Insert", RibbonTab::Insert, cx))
                    .child(self.tab_header("tab-view", "View", RibbonTab::View, cx))
                    .when(self.table.is_some(), |d| {
                        d.child(self.tab_header("tab-table", "Table Tools", RibbonTab::Table, cx))
                    }),
            )
            .into_any_element();
        let bar = self.command_bar(window, cx);
        let label = self.keytips_label();
        self.layout(tabs, bar, window, cx)
            .id("ribbon")
            .key_context("Ribbon")
            .track_focus(&focus)
            .role(Role::Group)
            .aria_label(label)
            .on_key_down(
                cx.listener(|r, ev: &KeyDownEvent, window, cx| r.keytip_key(ev, window, cx)),
            )
            .on_action(cx.listener(|r, _: &RibbonEscape, window, cx| r.escape(window, cx)))
    }
}

/// The Ribbon's key bindings, for tests in other modules.
#[cfg(test)]
pub(crate) fn bind_keys_for_tests(cx: &mut gpui_kit::TestAppContext) {
    cx.update(bind_keys);
}

#[cfg(test)]
mod ui_tests;

/// gpui-kit's theme and component state, which the Ribbon's widgets need,
/// for tests that render a Workspace.
#[cfg(test)]
pub(crate) fn init_for_tests(cx: &mut gpui_kit::TestAppContext) {
    // The Appearance is the thread's: an earlier test's must not leak in.
    crate::appearance::reset_for_tests();
    cx.update(|cx| {
        if !cx.has_global::<gpui_kit::component::Theme>() {
            gpui_kit::init(cx);
            crate::dialog_keys::bind_keys(cx);
        }
    });
}

#[cfg(test)]
mod tests;
