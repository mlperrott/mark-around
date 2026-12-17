//! The Ribbon (PRD 4.5), and the GPUI Actions
//! behind it: the Home tab, the Insert tab (`insert.rs`), the View tab
//! (View Modes, the file tree, Focus mode, split panes), and the Table
//! Tools Contextual Tab, shown last, only while the caret is in a table,
//! so the other tabs never shift. Each button dispatches
//! the same Action as its shortcut, to the active Editor (the file tree's
//! and the panes' go on up to the Workspace); the Editor runs the command
//! as one undo step of minimal text edits (`markaround_syntax::commands`, ADR-0002), or for Table
//! Tools as one Structural Table Edit (`structure.rs`). In Reading Mode
//! every editing button is off; the View tab stays on.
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
use markaround_syntax::commands::{self, Command};
use markaround_syntax::format::{ActiveFormatFlags as F, BlockFormat};
use markaround_syntax::BlockKind;
use markaround_table::Align;
use std::borrow::Cow;

mod display;
mod file_menu;
mod keytips;
mod palette;

pub(crate) use display::DisplayMode;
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
        // The Appearance (`palette.rs`): the system's, or always Light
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

/// The Insert tab's grid picker: the largest table it offers.
pub(crate) const PICKER_ROWS: usize = 8;
pub(crate) const PICKER_COLS: usize = 10;
/// The table the Insert Table shortcut makes: rows (with the header) and
/// columns.
pub(crate) const DEFAULT_TABLE: (usize, usize) = (3, 3);
/// The Ribbon's height in Compact mode: one row.
const RIBBON_H: f32 = 34.0;

/// In Source Mode, the formatting at the caret in a block larger than this
/// is read from the lines around it only, so that typing in a list that is
/// a whole 5 MB Document does not parse all of it at every key.
const LARGE_BLOCK: usize = 256 * 1024;
/// How many lines, at most, on each side.
const NEAR_LINES: usize = 64;

assets::icon_assets!(
    RibbonIcons,
    [
        Bold,
        Italic,
        Strikethrough,
        Code,
        RemoveFormatting,
        TextQuote,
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
        SunMoon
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

pub(crate) fn bind_keys(cx: &mut App) {
    // Cmd on macOS, Ctrl elsewhere (as in `workspace::bind_keys`).
    let mac = cfg!(target_os = "macos");
    let k = |m: &'static str, o: &'static str| if mac { m } else { o };
    let ctx = Some("Editor");
    cx.bind_keys([
        KeyBinding::new(k("cmd-b", "ctrl-b"), Bold, ctx),
        KeyBinding::new(k("cmd-i", "ctrl-i"), Italic, ctx),
        KeyBinding::new(k("cmd-shift-x", "ctrl-shift-x"), Strikethrough, ctx),
        // Cmd/Ctrl+E is Source Mode.
        KeyBinding::new(k("cmd-`", "ctrl-`"), InlineCode, ctx),
        KeyBinding::new(k("cmd-\\", "ctrl-\\"), ClearFormatting, ctx),
        KeyBinding::new(k("cmd-0", "ctrl-0"), Paragraph, ctx),
        KeyBinding::new(k("cmd-1", "ctrl-1"), Heading1, ctx),
        KeyBinding::new(k("cmd-2", "ctrl-2"), Heading2, ctx),
        KeyBinding::new(k("cmd-3", "ctrl-3"), Heading3, ctx),
        KeyBinding::new(k("cmd-4", "ctrl-4"), Heading4, ctx),
        KeyBinding::new(k("cmd-5", "ctrl-5"), Heading5, ctx),
        KeyBinding::new(k("cmd-6", "ctrl-6"), Heading6, ctx),
        // Letters, not shifted digits or punctuation: a shifted key's name
        // differs by keyboard layout and platform.
        KeyBinding::new(k("cmd-shift-b", "ctrl-shift-b"), Blockquote, ctx),
        KeyBinding::new(k("cmd-shift-l", "ctrl-shift-l"), BulletedList, ctx),
        KeyBinding::new(k("cmd-shift-n", "ctrl-shift-n"), NumberedList, ctx),
        KeyBinding::new(k("cmd-shift-t", "ctrl-shift-t"), TaskList, ctx),
        KeyBinding::new(k("cmd-]", "ctrl-]"), Indent, ctx),
        KeyBinding::new(k("cmd-[", "ctrl-["), Outdent, ctx),
        // Tables. Letters with Ctrl+Alt+Shift stay clear of the desktop's
        // own Ctrl+Alt shortcuts (a terminal, workspaces).
        KeyBinding::new(k("cmd-alt-shift-i", "ctrl-alt-shift-i"), InsertTable, ctx),
        KeyBinding::new(k("cmd-alt-up", "alt-shift-up"), InsertRowAbove, ctx),
        KeyBinding::new(k("cmd-alt-down", "alt-shift-down"), InsertRowBelow, ctx),
        KeyBinding::new(k("cmd-alt-left", "alt-shift-left"), InsertColumnLeft, ctx),
        KeyBinding::new(
            k("cmd-alt-right", "alt-shift-right"),
            InsertColumnRight,
            ctx,
        ),
        KeyBinding::new(k("cmd-alt-shift-d", "ctrl-alt-shift-d"), DeleteRow, ctx),
        KeyBinding::new(k("cmd-alt-shift-k", "ctrl-alt-shift-k"), DeleteColumn, ctx),
        KeyBinding::new(
            k("cmd-alt-shift-backspace", "ctrl-alt-shift-backspace"),
            DeleteTable,
            ctx,
        ),
        KeyBinding::new(
            k("cmd-alt-shift-l", "ctrl-alt-shift-l"),
            AlignColumnLeft,
            ctx,
        ),
        KeyBinding::new(
            k("cmd-alt-shift-e", "ctrl-alt-shift-e"),
            AlignColumnCenter,
            ctx,
        ),
        KeyBinding::new(
            k("cmd-alt-shift-r", "ctrl-alt-shift-r"),
            AlignColumnRight,
            ctx,
        ),
        KeyBinding::new(k("cmd-alt-shift-a", "ctrl-alt-shift-a"), SortAscending, ctx),
        KeyBinding::new(
            k("cmd-alt-shift-z", "ctrl-alt-shift-z"),
            SortDescending,
            ctx,
        ),
        KeyBinding::new(k("cmd-alt-shift-c", "ctrl-alt-shift-c"), CsvToTable, ctx),
        // Insert.
        KeyBinding::new(k("cmd-k", "ctrl-k"), InsertLink, ctx),
        KeyBinding::new(k("cmd-shift-i", "ctrl-shift-i"), InsertImage, ctx),
        KeyBinding::new(k("cmd-alt-shift-h", "ctrl-alt-shift-h"), InsertRule, ctx),
        KeyBinding::new(
            k("cmd-alt-shift-n", "ctrl-alt-shift-n"),
            InsertFootnote,
            ctx,
        ),
        KeyBinding::new(k("cmd-shift-c", "ctrl-shift-c"), InsertCodeBlock, ctx),
        KeyBinding::new(k("cmd-shift-m", "ctrl-shift-m"), InsertInlineMath, ctx),
        KeyBinding::new(
            k("cmd-alt-shift-m", "ctrl-alt-shift-m"),
            InsertMathBlock,
            ctx,
        ),
        // View (PRD 4.3: Cmd/Ctrl+E is Source Mode).
        KeyBinding::new(k("cmd-e", "ctrl-e"), ToggleSourceMode, ctx),
        KeyBinding::new(k("cmd-shift-e", "ctrl-shift-e"), ToggleReadingMode, ctx),
        KeyBinding::new(
            k("cmd-alt-shift-f", "ctrl-alt-shift-f"),
            ToggleFocusMode,
            ctx,
        ),
        // The Workspace's, so it works with no tab open too.
        KeyBinding::new(
            k("cmd-alt-shift-t", "ctrl-alt-shift-t"),
            ToggleFileTree,
            Some("Workspace"),
        ),
        // The Outline.
        KeyBinding::new(
            k("cmd-alt-shift-g", "ctrl-alt-shift-g"),
            ToggleOutline,
            Some("Workspace"),
        ),
        // Ribbon Display Modes and KeyTips: the Workspace's too.
        KeyBinding::new(
            k("cmd-alt-shift-b", "ctrl-alt-shift-b"),
            CycleRibbonDisplayMode,
            Some("Workspace"),
        ),
        KeyBinding::new("escape", RibbonEscape, Some("Ribbon")),
    ]);
    // Alt alone, pressed and released, on Windows and Linux. On macOS Alt
    // is Option, which types characters: the shortcut only.
    if !mac {
        cx.bind_keys([KeyBinding::new("alt", KeyTipsAlt, Some("Workspace"))]);
    }
    cx.bind_keys([keytips_binding(cx)]);
}

/// The settings file's key for the KeyTips shortcut.
pub(crate) const KEYTIPS_SETTING: &str = "keytips_shortcut";

/// The KeyTips shortcut when the settings name none: F10 on Windows and
/// Linux (Office's), Cmd+Alt+K on macOS.
pub(crate) fn default_keytips_shortcut() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-alt-k"
    } else {
        "f10"
    }
}

/// The KeyTips shortcut's binding: the user's (`keytips_shortcut` in the
/// settings file, in GPUI's keystroke syntax such as `ctrl-alt-k`), or
/// the default if they set none or one that does not parse.
fn keytips_binding(cx: &App) -> KeyBinding {
    let context = KeyBindingContextPredicate::parse("Workspace")
        .ok()
        .map(std::rc::Rc::new);
    let load = |keys: &str| {
        KeyBinding::load(
            keys,
            Box::new(ShowKeyTips),
            context.clone(),
            false,
            None,
            cx,
        )
    };
    // An empty value would bind no keys at all.
    if let Some(keys) = crate::settings::get(cx, KEYTIPS_SETTING).filter(|k| !k.trim().is_empty()) {
        match load(&keys) {
            Ok(b) => return b,
            Err(e) => eprintln!("markaround: {KEYTIPS_SETTING} = {keys}: {e}"),
        }
    }
    KeyBinding::new(default_keytips_shortcut(), ShowKeyTips, Some("Workspace"))
}

/// Register the Ribbon's own Workspace-wide Actions (Display Modes, the
/// Appearance and KeyTips) on the Workspace's element. `modal`: whether the Quick
/// Switcher or Command Palette has the keyboard, so KeyTips must not take
/// it.
pub(crate) fn on_workspace_actions<E: InteractiveElement>(
    el: E,
    ribbon: &Entity<Ribbon>,
    modal: impl Fn(&App) -> bool + 'static,
) -> E {
    let r = ribbon.downgrade();
    let toggle = r.clone();
    let alt = r.clone();
    let modal = std::rc::Rc::new(modal);
    let modal2 = modal.clone();
    el.on_action(|_: &RibbonCompact, _, cx| DisplayMode::Compact.choose(cx))
        .on_action(|_: &RibbonClassic, _, cx| DisplayMode::Classic.choose(cx))
        .on_action(|_: &RibbonCollapsed, _, cx| DisplayMode::Collapsed.choose(cx))
        .on_action(|_: &RibbonHidden, _, cx| DisplayMode::Hidden.choose(cx))
        .on_action(|_: &CycleRibbonDisplayMode, _, cx| DisplayMode::current(cx).next().choose(cx))
        .on_action(choose_appearance::<AppearanceSystem>(
            &r,
            AppearanceSetting::System,
        ))
        .on_action(choose_appearance::<AppearanceLight>(
            &r,
            AppearanceSetting::Light,
        ))
        .on_action(choose_appearance::<AppearanceDark>(
            &r,
            AppearanceSetting::Dark,
        ))
        .on_action(move |_: &ShowKeyTips, window, cx| {
            if modal(cx) {
                return;
            }
            let _ = toggle.update(cx, |r, cx| r.toggle_keytips(window, cx));
        })
        .on_action(move |_: &KeyTipsAlt, window, cx| {
            let modal = modal2(cx);
            let _ = alt.update(cx, |r, cx| r.lone_alt(modal, window, cx));
        })
}

/// The Workspace's handler for the Action that chooses `setting`. A pick
/// from the View tab's dropdown reaches the Workspace without passing
/// through `Ribbon::dispatch`, so the handler closes the Collapsed (or
/// Hidden) overlay itself and gives the Document the keyboard back.
/// Deferred: a KeyTip runs the Action inside the Ribbon's own update.
fn choose_appearance<A: Action>(
    ribbon: &WeakEntity<Ribbon>,
    setting: AppearanceSetting,
) -> impl Fn(&A, &mut Window, &mut App) + 'static {
    let ribbon = ribbon.clone();
    move |_, window, cx| {
        setting.choose(cx);
        let ribbon = ribbon.clone();
        window.defer(cx, move |window, cx| {
            // A Ribbon already gone has no overlay to close.
            let _ = ribbon.update(cx, |r, cx| r.close_overlay(true, window, cx));
        });
    }
}

/// Register the Home commands' Actions on the Editor's element.
pub(crate) fn on_actions<E: InteractiveElement>(el: E, cx: &mut Context<Editor>) -> E {
    fn on<A: Action, E: InteractiveElement>(el: E, cx: &mut Context<Editor>, cmd: Command) -> E {
        el.on_action(cx.listener(move |e, _: &A, _, cx| {
            e.run_command(cmd);
            cx.notify();
        }))
    }
    let el = on::<Bold, _>(el, cx, Command::Bold);
    let el = on::<Italic, _>(el, cx, Command::Italic);
    let el = on::<Strikethrough, _>(el, cx, Command::Strikethrough);
    let el = on::<InlineCode, _>(el, cx, Command::InlineCode);
    let el = on::<ClearFormatting, _>(el, cx, Command::ClearFormatting);
    let el = on::<Paragraph, _>(el, cx, Command::Heading(0));
    let el = on::<Heading1, _>(el, cx, Command::Heading(1));
    let el = on::<Heading2, _>(el, cx, Command::Heading(2));
    let el = on::<Heading3, _>(el, cx, Command::Heading(3));
    let el = on::<Heading4, _>(el, cx, Command::Heading(4));
    let el = on::<Heading5, _>(el, cx, Command::Heading(5));
    let el = on::<Heading6, _>(el, cx, Command::Heading(6));
    let el = on::<Blockquote, _>(el, cx, Command::Blockquote);
    let el = on::<BulletedList, _>(el, cx, Command::BulletedList);
    let el = on::<NumberedList, _>(el, cx, Command::NumberedList);
    let el = on::<TaskList, _>(el, cx, Command::TaskList);
    let el = on::<Indent, _>(el, cx, Command::Indent);
    let el = on::<Outdent, _>(el, cx, Command::Outdent);
    fn table<A: Action, E: InteractiveElement>(
        el: E,
        cx: &mut Context<Editor>,
        cmd: TableCommand,
    ) -> E {
        el.on_action(cx.listener(move |e, _: &A, window, cx| {
            e.run_table_command(cmd, window, cx);
            cx.notify();
        }))
    }
    let el = el.on_action(cx.listener(|e, _: &CsvToTable, _, cx| {
        e.csv_to_table();
        cx.notify();
    }));
    let el = el.on_action(cx.listener(|e, _: &InsertTable, _, cx| {
        let (rows, cols) = DEFAULT_TABLE;
        e.insert_table(rows, cols);
        cx.notify();
    }));
    let el = table::<InsertRowAbove, _>(el, cx, TableCommand::InsertRowAbove);
    let el = table::<InsertRowBelow, _>(el, cx, TableCommand::InsertRowBelow);
    let el = table::<InsertColumnLeft, _>(el, cx, TableCommand::InsertColumnLeft);
    let el = table::<InsertColumnRight, _>(el, cx, TableCommand::InsertColumnRight);
    let el = table::<DeleteRow, _>(el, cx, TableCommand::DeleteRows);
    let el = table::<DeleteColumn, _>(el, cx, TableCommand::DeleteColumns);
    let el = table::<DeleteTable, _>(el, cx, TableCommand::DeleteTable);
    let el = table::<AlignColumnLeft, _>(el, cx, TableCommand::Align(Align::Left));
    let el = table::<AlignColumnCenter, _>(el, cx, TableCommand::Align(Align::Center));
    let el = table::<AlignColumnRight, _>(el, cx, TableCommand::Align(Align::Right));
    let el = table::<SortAscending, _>(el, cx, TableCommand::Sort { descending: false });
    let el = table::<SortDescending, _>(el, cx, TableCommand::Sort { descending: true });
    fn edit<A: Action, E: InteractiveElement>(
        el: E,
        cx: &mut Context<Editor>,
        run: fn(&mut Editor) -> bool,
    ) -> E {
        el.on_action(cx.listener(move |e, _: &A, _, cx| {
            run(e);
            cx.notify();
        }))
    }
    let el = el.on_action(cx.listener(|e, _: &InsertLink, window, cx| {
        e.open_link_dialog(window, cx);
    }));
    let el = el.on_action(cx.listener(|e, _: &InsertImage, window, cx| {
        e.open_image_dialog(window, cx);
    }));
    let el = edit::<InsertRule, _>(el, cx, Editor::insert_rule);
    let el = edit::<InsertFootnote, _>(el, cx, Editor::insert_footnote);
    let el = edit::<InsertCodeBlock, _>(el, cx, |e| e.insert_code_block(""));
    let el = edit::<InsertDiagram, _>(el, cx, |e| e.insert_diagram(crate::insert::DIAGRAMS[0].1));
    let el = edit::<InsertInlineMath, _>(el, cx, Editor::insert_inline_math);
    let el = edit::<InsertMathBlock, _>(el, cx, Editor::insert_math_block);
    let el = edit::<ToggleSourceMode, _>(el, cx, |e| {
        e.toggle_view_mode();
        true
    });
    let el = edit::<ToggleReadingMode, _>(el, cx, |e| {
        e.toggle_reading_mode();
        true
    });
    let el = edit::<ShowLivePreview, _>(el, cx, |e| {
        e.set_view_mode(ViewMode::Live);
        true
    });
    let el = edit::<ShowSourceMode, _>(el, cx, |e| {
        e.set_view_mode(ViewMode::Source);
        true
    });
    let el = edit::<ShowReadingMode, _>(el, cx, |e| {
        e.set_view_mode(ViewMode::Reading);
        true
    });
    edit::<ToggleFocusMode, _>(el, cx, |e| {
        e.toggle_focus_mode();
        true
    })
}

pub(crate) fn heading_action(level: u8) -> Box<dyn Action> {
    match level {
        1 => Box::new(Heading1),
        2 => Box::new(Heading2),
        3 => Box::new(Heading3),
        4 => Box::new(Heading4),
        5 => Box::new(Heading5),
        6 => Box::new(Heading6),
        _ => Box::new(Paragraph),
    }
}

pub(crate) fn heading_label(level: u8) -> &'static str {
    match level {
        1 => "Heading 1",
        2 => "Heading 2",
        3 => "Heading 3",
        4 => "Heading 4",
        5 => "Heading 5",
        6 => "Heading 6",
        _ => "Paragraph",
    }
}

/// The edit a command makes to `buffer` at the selection: one range of the
/// old text, its replacement, and the selection afterwards. `None` when the
/// command changes nothing.
///
/// The command sees the whole lines the selection touches, widened to
/// `context` (the top-level blocks around the selection): inline syntax is
/// parsed in its block, so an indented list item is not taken for code and
/// a span crossing a line break is seen whole.
pub(crate) fn plan(
    buffer: &markaround_text::Buffer,
    cmd: Command,
    anchor: usize,
    caret: usize,
    context: Option<std::ops::Range<usize>>,
) -> Option<(std::ops::Range<usize>, String, usize, usize)> {
    let (s, e) = (anchor.min(caret), anchor.max(caret));
    if !buffer.is_caret_boundary(s) || !buffer.is_caret_boundary(e) {
        return None;
    }
    let (mut first, mut last) = (s, e);
    if let Some(c) = context.filter(|c| c.start <= c.end && c.end <= buffer.len_bytes()) {
        first = first.min(c.start);
        // A block's range may end after its line break: its last line is
        // the one before.
        last = last.max(c.end.saturating_sub(1).max(c.start));
    }
    // Whole lines, without the last one's terminator.
    let start = buffer.line_start(buffer.line_of(first));
    let end = buffer.line_end(buffer.line_of(last)).max(e);
    let region = buffer.slice(start..end)?;
    let out = commands::apply(cmd, &region, start, anchor, caret)?;
    let (range, with) = out.splice(&region, start)?;
    Some((range, with, out.anchor, out.caret))
}

/// The Ribbon's derived state in an Editor: dropped on every edit.
#[derive(Default)]
pub(crate) struct FormatCache {
    /// The flags for (anchor, caret, View Mode).
    flags: Option<((usize, usize, ViewMode), F)>,
    /// The last block parsed, so moving the caret inside a long list does
    /// not parse it again.
    block: Option<(ViewMode, BlockFormat)>,
    /// Whether CSV/TSV to Table can run, for (the text it would convert,
    /// the buffer revision).
    pub(crate) convertible: Option<((std::ops::Range<usize>, u64), bool)>,
}

impl Editor {
    /// Run a Home command as one undo step.
    pub(crate) fn run_command(&mut self, cmd: Command) {
        self.try_command(cmd);
    }

    /// `run_command`, returning whether it changed the text.
    pub(crate) fn try_command(&mut self, cmd: Command) -> bool {
        if self.locked() {
            return false;
        }
        self.end_composition();
        // Inside a code block, Markdown delimiters are text.
        if cmd.is_inline() && self.format_flags().contains(F::CODE_BLOCK) {
            return false;
        }
        // In a table cell, a block command would write at the row's line
        // start (into the cell, or breaking the table): only inline ones.
        if !cmd.is_inline() && self.cell_cursor().is_some() {
            return false;
        }
        let sel = self.sel();
        // Only inline commands read the blocks around the selection (a
        // span may run past it); block commands act on its own lines, and
        // a block may be a whole 5 MB list.
        let context = if cmd.is_inline() {
            match (self.block_around(sel.start), self.block_around(sel.end)) {
                (Some((a, _)), Some((b, _))) => Some(a.start..b.end.max(a.end)),
                (Some((a, _)), None) | (None, Some((a, _))) => Some(a),
                (None, None) => None,
            }
        } else {
            None
        };
        let Some((range, with, anchor, caret)) = plan(
            &self.buffer,
            cmd,
            self.view.anchor,
            self.view.caret,
            context,
        ) else {
            return false;
        };
        self.apply_planned(range, &with, anchor, caret)
    }

    /// Replace `range` with `with` as one undo step, then select
    /// `anchor`/`caret`, offsets in the text as planned. Returns whether
    /// the text changed.
    pub(crate) fn apply_planned(
        &mut self,
        range: std::ops::Range<usize>,
        with: &str,
        anchor: usize,
        caret: usize,
    ) -> bool {
        let Some(landed) = self.splice(range.clone(), with, true) else {
            return false;
        };
        // Typing after the command is a new undo step.
        self.buffer.commit_group();
        // A Cell Edit may write the text elsewhere than `range` (with the
        // cell's padding, or a pipe it adds before it): the command's
        // selection moves with it.
        let planned = range.start..range.start + with.len();
        let moved = |o: usize| {
            if o < planned.start {
                o
            } else if o <= planned.end {
                (landed.start + (o - planned.start)).min(landed.end)
            } else {
                (o + landed.end).saturating_sub(planned.end)
            }
        };
        let (anchor, caret) = (moved(anchor), moved(caret));
        // Offsets from the command are checked against the new text before
        // they become the selection.
        if self.buffer.is_caret_boundary(anchor) && self.buffer.is_caret_boundary(caret) {
            self.view.anchor = anchor;
            self.view.caret = caret;
        }
        true
    }

    /// The formatting at the selection, for the Ribbon. Cached until the
    /// selection, the View Mode or the text changes (`after_edit` drops it).
    pub(crate) fn format_flags(&mut self) -> F {
        let key = (self.view.anchor, self.view.caret, self.view.mode);
        if let Some((k, f)) = self.view.format_cache.flags {
            if k == key {
                return f;
            }
        }
        let f = self.format_flags_at(self.sel());
        self.view.format_cache.flags = Some((key, f));
        f
    }

    /// The top-level block holding `p` (Document range), and its kind, from
    /// the block index in every View Mode.
    ///
    /// A caret in the indentation before a block, or just after the
    /// Document's last character, still belongs to it.
    pub(crate) fn block_around(&mut self, p: usize) -> Option<(std::ops::Range<usize>, BlockKind)> {
        let line = self.buffer.line_of(p);
        let line_end = self.buffer.line_end(line);
        self.block_index();
        let (idx, buffer) = (self.live.blocks(), &self.buffer);
        // Read only when the block index has no block at `p` itself.
        let indent_end = || {
            buffer.line_start(line)
                + buffer
                    .line_text(line)
                    .bytes()
                    .take_while(|&b| b == b' ' || b == b'\t')
                    .count()
        };
        let ends_line = || {
            p.checked_sub(1)
                .and_then(|q| buffer.slice(q..p))
                .is_some_and(|c| c == "\n" || c == "\r")
        };
        let b = idx
            .block_at(p)
            .or_else(|| {
                // Just after a block's last character, unless that is a
                // line break: then `p` is on the line after it.
                p.checked_sub(1)
                    .and_then(|q| idx.block_at(q))
                    .filter(|b| b.range.end == p && !ends_line())
            })
            .or_else(|| {
                // In the indentation before a block that starts later on
                // this line.
                let indent_end = indent_end();
                (p <= indent_end)
                    .then(|| idx.block_at(indent_end))
                    .flatten()
                    .filter(|b| b.range.start <= line_end.max(indent_end))
            })?;
        Some((b.range.clone(), b.kind))
    }

    /// The run of non-blank lines around `p`, up to `NEAR_LINES` each way.
    fn lines_near(&self, p: usize) -> std::ops::Range<usize> {
        let line = self.buffer.line_of(p);
        let blank = |l: usize| self.buffer.line_text(l).trim().is_empty();
        let first = (line.saturating_sub(NEAR_LINES)..line)
            .rev()
            .take_while(|&l| !blank(l))
            .last()
            .unwrap_or(line);
        let last = (line + 1..self.buffer.len_lines().min(line + 1 + NEAR_LINES))
            .take_while(|&l| !blank(l))
            .last()
            .unwrap_or(line);
        self.buffer.line_start(first)..self.buffer.line_end(last)
    }

    /// The formatting at `sel` (Document offsets), as `format_flags` gives
    /// it for the selection.
    pub(crate) fn format_flags_at(&mut self, sel: std::ops::Range<usize>) -> F {
        let Some((range, kind)) = self.block_around(sel.start) else {
            return F::NONE;
        };
        // The block index already knows these blocks hold no formatting.
        match kind {
            // Front Matter is raw text, like code.
            BlockKind::CodeBlock | BlockKind::FrontMatter(_) => return F::CODE_BLOCK,
            BlockKind::Rule | BlockKind::Html | BlockKind::MathBlock => return F::NONE,
            _ => {}
        }
        // An indented code block's range begins after its indent.
        let mut from = self.buffer.line_start(self.buffer.line_of(range.start));
        let mut range = range;
        let mode = self.view.mode;
        if mode == ViewMode::Source && range.len() > LARGE_BLOCK {
            let near = self.lines_near(sel.start);
            from = from.max(near.start);
            range.end = range.end.min(near.end);
        }
        let cached = self
            .view
            .format_cache
            .block
            .as_ref()
            .filter(|(m, f)| *m == mode && f.range() == (from..range.end));
        if let Some((_, f)) = cached {
            return f.at(sel);
        }
        let Some(f) = self
            .buffer
            .slice(from..range.end)
            .and_then(|t| BlockFormat::parse(&t, from))
        else {
            return F::NONE;
        };
        let flags = f.at(sel);
        self.view.format_cache.block = Some((mode, f));
        flags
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
    pub(crate) diagram_open: bool,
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

    /// The language list chose `lang` for a new code block.
    fn insert_code_block(&mut self, lang: &str, window: &mut Window, cx: &mut App) {
        self.lang_open = false;
        if let Some(e) = self.editor.as_ref().and_then(|e| e.upgrade()) {
            e.update(cx, |e, cx| {
                e.insert_code_block(lang);
                cx.notify();
            });
        }
        if let Some(t) = &self.target {
            window.focus(t, cx);
        }
    }

    /// The type list chose the Diagram `source` to start from.
    fn insert_diagram(&mut self, source: &str, window: &mut Window, cx: &mut App) {
        self.diagram_open = false;
        if let Some(e) = self.editor.as_ref().and_then(|e| e.upgrade()) {
            e.update(cx, |e, cx| {
                e.insert_diagram(source);
                cx.notify();
            });
        }
        if let Some(t) = &self.target {
            window.focus(t, cx);
        }
    }

    /// The grid picker chose a table of `rows` (with the header) by `cols`.
    fn insert_table(&mut self, rows: usize, cols: usize, window: &mut Window, cx: &mut App) {
        if let Some(e) = self.editor.as_ref().and_then(|e| e.upgrade()) {
            e.update(cx, |e, cx| {
                e.insert_table(rows, cols);
                cx.notify();
            });
        }
        if let Some(t) = &self.target {
            window.focus(t, cx);
        }
    }

    /// The Ribbon as a cached view: laid out at a fixed height and only
    /// re-rendered when `sync` notifies it.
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
    /// break the table.
    pub(crate) fn home_enabled(&self, b: &HomeButton) -> bool {
        self.enabled && !(b.block && self.table.is_some())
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
            .accessibility_label(format!("{label} tab"))
            .selected(on)
            .toggled(on)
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

    /// The Insert tab's code block button: a list of languages, and a
    /// field for any other, each inserting a fenced block (around the
    /// selected lines, if any).
    fn language_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // The free-text field exists only while the list is open.
        let input = match (&self.lang_input, self.lang_open && self.enabled) {
            (_, false) => {
                self.lang_input = None;
                None
            }
            (Some((i, _)), true) => Some(i.clone()),
            (None, true) => {
                let i = cx.new(|cx| InputState::new(window, cx).placeholder("Other language"));
                let sub = cx.subscribe_in(&i, window, |r, i, ev: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = ev {
                        let lang = i.read(cx).value().to_string();
                        r.insert_code_block(&lang, window, cx);
                        cx.notify();
                    }
                });
                self.lang_input = Some((i.clone(), sub));
                Some(i)
            }
        };
        let b = Button::new("insert-code-block").ghost();
        let b = if self.display == DisplayMode::Classic {
            self.face(b, assets::IconName::SquareCode, "Code Block")
        } else {
            // The icon as a child, not `.icon()`: an icon-only Button is a
            // fixed square with no room for the caret, which spilled over
            // the next button.
            b.child(Icon::new(assets::IconName::SquareCode))
        };
        let trigger = b
            .dropdown_caret(true)
            .accessibility_label("Insert Code Block")
            .tooltip_with_action("Code Block", &InsertCodeBlock, Some("Editor"))
            .debug_selector(|| "insert-code-block".into())
            .disabled(!self.enabled);
        // Disabled, it opens nothing: a disabled Button still lets the
        // press through to a Popover around it.
        if !self.enabled {
            return self.with_badge(trigger, "insert-code-block");
        }
        let me = cx.entity().downgrade();
        let toggled = me.clone();
        let popover = Popover::new("code-language")
            .trigger(trigger)
            .open(self.lang_open)
            .on_open_change(move |open, _, cx| {
                let _ = toggled.update(cx, |r, cx| {
                    r.lang_open = *open && r.enabled;
                    cx.notify();
                });
            })
            .content(move |_, _, cx| {
                let popover = cx.entity().downgrade();
                let mut grid = div().flex().flex_wrap().w(px(300.));
                for (i, (label, lang)) in crate::insert::language_choices().enumerate() {
                    let (me, pop) = (me.clone(), popover.clone());
                    grid = grid.child(
                        div().w(px(100.)).child(
                            Button::new(("code-lang", i))
                                .ghost()
                                .label(label)
                                .debug_selector(move || format!("lang-{label}"))
                                .on_click(move |_, window, cx| {
                                    let _ = me.update(cx, |r, cx| {
                                        r.insert_code_block(lang, window, cx);
                                        cx.notify();
                                    });
                                    let _ = pop.update(cx, |s, cx| s.dismiss(window, cx));
                                }),
                        ),
                    );
                }
                // The Edit menu works in the language field (macOS).
                crate::edit::forward_to_text_fields(div())
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p_1()
                    .text_size(px(12.))
                    .child("Code block language")
                    .child(grid)
                    .children(
                        input
                            .as_ref()
                            .map(|i| Input::new(i).aria_label("Other language")),
                    )
            });
        self.with_badge(popover, "insert-code-block")
    }

    /// The Insert tab's diagram button: a list of types, each inserting a
    /// small Diagram of that type to start from.
    fn diagram_picker(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let b = Button::new("insert-diagram").ghost();
        let b = if self.display == DisplayMode::Classic {
            self.face(b, assets::IconName::Workflow, "Diagram")
        } else {
            // As the code block button: room for the caret.
            b.child(Icon::new(assets::IconName::Workflow))
        };
        let trigger = b
            .dropdown_caret(true)
            .accessibility_label("Insert Diagram")
            .tooltip_with_action("Diagram", &InsertDiagram, Some("Editor"))
            .debug_selector(|| "insert-diagram".into())
            .disabled(!self.enabled);
        // Disabled, it opens nothing (see `language_picker`).
        if !self.enabled {
            return self.with_badge(trigger, "insert-diagram");
        }
        let me = cx.entity().downgrade();
        let toggled = me.clone();
        let popover = Popover::new("diagram-type")
            .trigger(trigger)
            .open(self.diagram_open)
            .on_open_change(move |open, _, cx| {
                let _ = toggled.update(cx, |r, cx| {
                    r.diagram_open = *open && r.enabled;
                    cx.notify();
                });
            })
            .content(move |_, _, cx| {
                let popover = cx.entity().downgrade();
                let mut grid = div().flex().flex_wrap().w(px(300.));
                for (i, (label, source)) in crate::insert::DIAGRAMS.iter().enumerate() {
                    let (me, pop) = (me.clone(), popover.clone());
                    grid = grid.child(
                        div().w(px(150.)).child(
                            Button::new(("diagram-type", i))
                                .ghost()
                                .label(*label)
                                .debug_selector(move || format!("diagram-{label}"))
                                .on_click(move |_, window, cx| {
                                    let _ = me.update(cx, |r, cx| {
                                        r.insert_diagram(source, window, cx);
                                        cx.notify();
                                    });
                                    let _ = pop.update(cx, |s, cx| s.dismiss(window, cx));
                                }),
                        ),
                    );
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p_1()
                    .text_size(px(12.))
                    .child("Diagram type")
                    .child(grid)
            });
        self.with_badge(popover, "insert-diagram")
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
                b.accessibility_label(*label)
                    .tooltip_with_action(*label, &*action, Some("Editor"))
                    .selected(current)
                    .toggled(current)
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

    /// The Insert tab's table grid picker: hover to choose a size, click
    /// to insert that table at the caret.
    fn grid_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let me = cx.entity().downgrade();
        let b = Button::new("insert-table").ghost();
        let b = if self.display == DisplayMode::Classic {
            self.face(b, assets::IconName::Table, "Table")
        } else {
            b.icon(Icon::new(assets::IconName::Table)).label("Table")
        };
        let trigger = b
            .dropdown_caret(true)
            .accessibility_label("Insert Table")
            .tooltip_with_action("Insert Table", &InsertTable, Some("Editor"))
            .debug_selector(|| "insert-table".into())
            .disabled(!self.enabled);
        // Disabled, it opens nothing (see `language_picker`).
        if !self.enabled {
            return self.with_badge(trigger, "insert-table");
        }
        let toggled = cx.entity().downgrade();
        let popover = Popover::new("table-picker")
            .trigger(trigger)
            .open(self.picker_open)
            .on_open_change(move |open, _, cx| {
                let _ = toggled.update(cx, |r, cx| {
                    r.picker_open = *open && r.enabled;
                    cx.notify();
                });
            })
            .content(move |_, _, cx| {
                let popover = cx.entity().downgrade();
                let (rows, cols) = me.upgrade().map_or((1, 1), |r| r.read(cx).pick);
                // Cells touch, each with a margin inside it, so there is no
                // gap the pointer could fall into.
                let mut grid = div().flex().flex_col();
                for r in 0..PICKER_ROWS {
                    let mut line = div().flex();
                    for c in 0..PICKER_COLS {
                        let on = r < rows && c < cols;
                        let (hover, click, pop, pop2) =
                            (me.clone(), me.clone(), popover.clone(), popover.clone());
                        let size = (r + 1, c + 1);
                        line = line.child(
                            div()
                                .id(("picker-cell", r * PICKER_COLS + c))
                                .debug_selector(move || format!("picker-{}x{}", size.0, size.1))
                                .size(px(18.))
                                .p(px(1.))
                                .child(
                                    div()
                                        .size_full()
                                        .border_1()
                                        .rounded(px(2.))
                                        .border_color(if on {
                                            crate::appearance::current().accent
                                        } else {
                                            crate::appearance::current().border
                                        })
                                        .bg(if on {
                                            crate::appearance::current().selected_bg
                                        } else {
                                            crate::appearance::current().background
                                        }),
                                )
                                .on_mouse_move(move |_, _, cx| {
                                    let changed = hover
                                        .update(cx, |rb, cx| {
                                            let changed = rb.pick != size;
                                            if changed {
                                                rb.pick = size;
                                                cx.notify();
                                            }
                                            changed
                                        })
                                        .unwrap_or(false);
                                    // Only a new size repaints the grid.
                                    if changed {
                                        let _ = pop2.update(cx, |_, cx| cx.notify());
                                    }
                                })
                                .on_click(move |_, window, cx| {
                                    if let Some(rb) = click.upgrade() {
                                        rb.update(cx, |rb, cx| {
                                            rb.picker_open = false;
                                            rb.insert_table(size.0, size.1, window, cx);
                                            cx.notify();
                                        });
                                    }
                                    let _ = pop.update(cx, |s, cx| s.dismiss(window, cx));
                                }),
                        );
                    }
                    grid = grid.child(line);
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .p_1()
                    .text_size(px(12.))
                    .child(format!(
                        "{cols} column{} × {rows} row{}",
                        if cols == 1 { "" } else { "s" },
                        if rows == 1 { "" } else { "s" }
                    ))
                    .child(grid)
            });
        self.with_badge(popover, "insert-table")
    }
}

/// One Table Tools button: its Action is the one its shortcut runs.
pub(crate) struct TableButton {
    id: &'static str,
    icon: assets::IconName,
    /// The icon is drawn turned a quarter turn clockwise.
    turned: bool,
    pub(crate) label: &'static str,
    pub(crate) action: fn() -> Box<dyn Action>,
    enabled: fn(&TableState) -> bool,
    /// Shown pressed when this returns `Some(true)`.
    active: fn(&TableState) -> Option<bool>,
}

const fn tb(
    id: &'static str,
    icon: assets::IconName,
    label: &'static str,
    action: fn() -> Box<dyn Action>,
    enabled: fn(&TableState) -> bool,
    active: fn(&TableState) -> Option<bool>,
) -> TableButton {
    TableButton {
        id,
        icon,
        turned: false,
        label,
        action,
        enabled,
        active,
    }
}

impl TableButton {
    /// This button with its icon turned a quarter turn.
    const fn turned(self) -> Self {
        TableButton {
            turned: true,
            ..self
        }
    }
}

/// The View tab's Split Right and Split Down icons, which no Table Tools
/// command shares.
const SPLIT_RIGHT_ICON: assets::IconName = assets::IconName::Columns2;
const SPLIT_DOWN_ICON: assets::IconName = assets::IconName::Rows2;

/// The Insert tab's CSV/TSV to Table button: the selection, or the
/// paragraph at the caret, as a table. On only when that text is tabular.
pub(crate) const CSV_TO_TABLE: TableButton = tb(
    "csv-to-table",
    assets::IconName::FileSpreadsheet,
    "CSV or TSV to Table",
    || Box::new(CsvToTable),
    |_| true,
    |_| None,
);

/// An Insert tab button: its Action is the one its shortcut runs.
pub(crate) struct CommandButton {
    id: &'static str,
    icon: assets::IconName,
    pub(crate) label: &'static str,
    pub(crate) action: fn() -> Box<dyn Action>,
}

const fn cb(
    id: &'static str,
    icon: assets::IconName,
    label: &'static str,
    action: fn() -> Box<dyn Action>,
) -> CommandButton {
    CommandButton {
        id,
        icon,
        label,
        action,
    }
}

/// The Insert tab's groups after Tables, in order: (group id, label,
/// buttons). The Blocks group also holds the code block's language list.
pub(crate) const INSERT_GROUPS: &[(&str, &str, &[CommandButton])] = &[
    (
        "links",
        "Links",
        &[
            cb("insert-link", assets::IconName::Link, "Link", || {
                Box::new(InsertLink)
            }),
            cb("insert-image", assets::IconName::Image, "Image", || {
                Box::new(InsertImage)
            }),
        ],
    ),
    (
        "blocks",
        "Blocks",
        &[
            cb(
                "insert-rule",
                assets::IconName::SeparatorHorizontal,
                "Horizontal Rule",
                || Box::new(InsertRule),
            ),
            cb(
                "insert-math-block",
                assets::IconName::Sigma,
                "Math Block",
                || Box::new(InsertMathBlock),
            ),
        ],
    ),
    (
        "notes",
        "Inline",
        &[
            cb(
                "insert-inline-math",
                assets::IconName::DollarSign,
                "Inline Math",
                || Box::new(InsertInlineMath),
            ),
            cb(
                "insert-footnote",
                assets::IconName::Superscript,
                "Footnote",
                || Box::new(InsertFootnote),
            ),
        ],
    ),
];

/// The View Modes, in the View tab's order: (id, label, icon, mode).
const VIEW_MODES: &[(&str, &str, assets::IconName, ViewMode)] = &[
    (
        "mode-live",
        "Live Preview",
        assets::IconName::FilePenLine,
        ViewMode::Live,
    ),
    (
        "mode-source",
        "Source",
        assets::IconName::CodeXml,
        ViewMode::Source,
    ),
    (
        "mode-reading",
        "Reading",
        assets::IconName::BookOpen,
        ViewMode::Reading,
    ),
];

/// The Action of a split pane button, by its id (`view_panes`).
pub(crate) fn pane_action(id: &str) -> Box<dyn Action> {
    match id {
        "split-right" => Box::new(crate::workspace::SplitRight),
        "split-down" => Box::new(crate::workspace::SplitDown),
        "close-split" => Box::new(crate::workspace::CloseSplit),
        _ => Box::new(NoAction),
    }
}

/// The shortcut Action that goes from View Mode `from` to `to`: Source
/// Mode's toggle or Reading Mode's, which both lead back to Live Preview.
pub(crate) fn mode_action(from: ViewMode, to: ViewMode) -> Box<dyn Action> {
    match (from, to) {
        (_, ViewMode::Source) | (ViewMode::Source, ViewMode::Live) => Box::new(ToggleSourceMode),
        _ => Box::new(ToggleReadingMode),
    }
}

/// The Table Tools tab's groups, in order: (group id, label, buttons).
pub(crate) const TABLE_GROUPS: &[(&str, &str, &[TableButton])] = &[
    (
        "rows",
        "Rows",
        &[
            tb(
                "row-above",
                assets::IconName::BetweenHorizontalStart,
                "Insert Row Above",
                || Box::new(InsertRowAbove),
                |_| true,
                |_| None,
            ),
            tb(
                "row-below",
                assets::IconName::BetweenHorizontalEnd,
                "Insert Row Below",
                || Box::new(InsertRowBelow),
                |_| true,
                |_| None,
            ),
            tb(
                "row-delete",
                assets::IconName::ListX,
                "Delete Row",
                || Box::new(DeleteRow),
                |t| t.can_delete_rows,
                |_| None,
            ),
        ],
    ),
    (
        "columns",
        "Columns",
        &[
            tb(
                "col-left",
                assets::IconName::BetweenVerticalStart,
                "Insert Column Left",
                || Box::new(InsertColumnLeft),
                |_| true,
                |_| None,
            ),
            tb(
                "col-right",
                assets::IconName::BetweenVerticalEnd,
                "Insert Column Right",
                || Box::new(InsertColumnRight),
                |_| true,
                |_| None,
            ),
            tb(
                "col-delete",
                assets::IconName::ListX,
                "Delete Column",
                || Box::new(DeleteColumn),
                |t| t.can_delete_cols,
                |_| None,
            )
            // Delete Row's rows turned into columns.
            .turned(),
        ],
    ),
    (
        "align",
        "Alignment",
        &[
            tb(
                "align-left",
                assets::IconName::TextAlignStart,
                "Align Left",
                || Box::new(AlignColumnLeft),
                |_| true,
                |t| Some(t.align == Some(Align::Left)),
            ),
            tb(
                "align-center",
                assets::IconName::TextAlignCenter,
                "Align Center",
                || Box::new(AlignColumnCenter),
                |_| true,
                |t| Some(t.align == Some(Align::Center)),
            ),
            tb(
                "align-right",
                assets::IconName::TextAlignEnd,
                "Align Right",
                || Box::new(AlignColumnRight),
                |_| true,
                |t| Some(t.align == Some(Align::Right)),
            ),
        ],
    ),
    (
        "sort",
        "Sort",
        &[
            tb(
                "sort-up",
                assets::IconName::ArrowDownAZ,
                "Sort Ascending",
                || Box::new(SortAscending),
                |t| t.rows > 2,
                |_| None,
            ),
            tb(
                "sort-down",
                assets::IconName::ArrowDownZA,
                "Sort Descending",
                || Box::new(SortDescending),
                |t| t.rows > 2,
                |_| None,
            ),
        ],
    ),
    (
        "table",
        "Table",
        &[tb(
            "table-delete",
            assets::IconName::Trash,
            "Delete Table",
            || Box::new(DeleteTable),
            |_| true,
            |_| None,
        )],
    ),
];

/// One Home-tab button: its Action is the one its shortcut runs.
pub(crate) struct HomeButton {
    id: &'static str,
    icon: assets::IconName,
    pub(crate) label: &'static str,
    pub(crate) action: fn() -> Box<dyn Action>,
    /// Shown pressed when this returns `Some(true)`; `None` for a plain button.
    active: fn(F) -> Option<bool>,
    /// A block command, off in a table cell.
    pub(crate) block: bool,
}

const fn home(
    id: &'static str,
    icon: assets::IconName,
    label: &'static str,
    action: fn() -> Box<dyn Action>,
    active: fn(F) -> Option<bool>,
) -> HomeButton {
    HomeButton {
        id,
        icon,
        label,
        action,
        active,
        block: false,
    }
}

/// A block command's button (see `HomeButton::block`).
const fn block(b: HomeButton) -> HomeButton {
    HomeButton { block: true, ..b }
}

/// The Font group, in order.
pub(crate) const FONT_BUTTONS: &[HomeButton] = &[
    home(
        "bold",
        assets::IconName::Bold,
        "Bold",
        || Box::new(Bold),
        |f| Some(f.contains(F::BOLD)),
    ),
    home(
        "italic",
        assets::IconName::Italic,
        "Italic",
        || Box::new(Italic),
        |f| Some(f.contains(F::ITALIC)),
    ),
    home(
        "strike",
        assets::IconName::Strikethrough,
        "Strikethrough",
        || Box::new(Strikethrough),
        |f| Some(f.contains(F::STRIKETHROUGH)),
    ),
    home(
        "code",
        assets::IconName::Code,
        "Inline Code",
        || Box::new(InlineCode),
        |f| Some(f.contains(F::CODE)),
    ),
    home(
        "clear",
        assets::IconName::RemoveFormatting,
        "Clear Formatting",
        || Box::new(ClearFormatting),
        |_| None,
    ),
];

/// The Paragraph group after the heading dropdown, in order.
pub(crate) const PARAGRAPH_BUTTONS: &[HomeButton] = &[
    block(home(
        "quote",
        assets::IconName::TextQuote,
        "Blockquote",
        || Box::new(Blockquote),
        |f| Some(f.contains(F::BLOCKQUOTE)),
    )),
    block(home(
        "bullets",
        assets::IconName::List,
        "Bulleted List",
        || Box::new(BulletedList),
        |f| Some(f.contains(F::BULLETED_LIST) && !f.contains(F::TASK_LIST)),
    )),
    block(home(
        "numbers",
        assets::IconName::ListOrdered,
        "Numbered List",
        || Box::new(NumberedList),
        |f| Some(f.contains(F::NUMBERED_LIST) && !f.contains(F::TASK_LIST)),
    )),
    block(home(
        "tasks",
        assets::IconName::ListTodo,
        "Task List",
        || Box::new(TaskList),
        |f| Some(f.contains(F::TASK_LIST)),
    )),
    block(home(
        "outdent",
        assets::IconName::ListIndentDecrease,
        "Outdent",
        || Box::new(Outdent),
        |_| None,
    )),
    block(home(
        "indent",
        assets::IconName::ListIndentIncrease,
        "Indent",
        || Box::new(Indent),
        |_| None,
    )),
];

/// The heading dropdown's entries, in order: Paragraph, then Heading 1-6.
pub(crate) const HEADING_LEVELS: std::ops::RangeInclusive<u8> = 0..=6;

impl Ribbon {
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
                    .dropdown_caret(true)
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
                for b in PARAGRAPH_BUTTONS {
                    paragraph = self.put(paragraph, self.button(b, f, cx), b.id);
                }
                bar = bar
                    .content(self.group(font, "Font"))
                    .content(sep())
                    .content(self.group(paragraph, "Paragraph"));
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
            .child(self.tab_header("tab-home", "Home", RibbonTab::Home, cx))
            .child(self.tab_header("tab-insert", "Insert", RibbonTab::Insert, cx))
            .child(self.tab_header("tab-view", "View", RibbonTab::View, cx))
            .when(self.table.is_some(), |d| {
                d.child(self.tab_header("tab-table", "Table Tools", RibbonTab::Table, cx))
            })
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
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{bind_keys, Ribbon, F};
    use crate::live::ViewMode;
    use crate::test_support::editor;
    use crate::Editor;
    use gpui_kit::{AppContext as _, TestAppContext, WindowHandle};
    use markaround_syntax::commands::Command;

    /// Table Tools' commands each have their own icon: none looks like
    /// another (the same icon, turned the same way), and none like the
    /// View tab's Split Right or Split Down.
    #[test]
    fn table_tools_icons_are_distinct() {
        let buttons: Vec<_> = super::TABLE_GROUPS
            .iter()
            .flat_map(|g| g.2.iter())
            .collect();
        for (i, a) in buttons.iter().enumerate() {
            for (split, name) in [
                (super::SPLIT_RIGHT_ICON, "Split Right"),
                (super::SPLIT_DOWN_ICON, "Split Down"),
            ] {
                assert!(a.icon != split, "{} looks like {name}", a.label);
            }
            for b in &buttons[i + 1..] {
                assert!(
                    (a.icon, a.turned) != (b.icon, b.turned),
                    "{} and {} look alike",
                    a.label,
                    b.label
                );
            }
        }
    }

    fn select(cx: &mut TestAppContext, w: WindowHandle<Editor>, anchor: usize, caret: usize) {
        w.update(cx, |e, _, _| {
            e.view.anchor = anchor;
            e.view.caret = caret;
        })
        .unwrap();
    }

    fn text(cx: &mut TestAppContext, w: WindowHandle<Editor>) -> String {
        w.update(cx, |e, _, _| e.buffer.text()).unwrap()
    }

    #[gpui_kit::test]
    fn a_command_is_one_undo_step_and_keeps_crlf(cx: &mut TestAppContext) {
        let src = "one\r\ntwo\r\n";
        let w = editor(cx, src);
        select(cx, w, 0, 8);
        w.update(cx, |e, _, _| {
            e.insert("x", false); // an open typing group before the command
            e.view.anchor = 0;
            e.view.caret = 3;
            e.run_command(Command::BulletedList);
            assert_eq!(e.buffer.text(), "- x\r\n");
            e.undo();
            assert_eq!(e.buffer.text(), "x\r\n");
            e.undo();
            assert_eq!(e.buffer.text(), src);
        })
        .unwrap();
        select(cx, w, 0, 8);
        w.update(cx, |e, _, _| {
            e.run_command(Command::NumberedList);
            assert_eq!(e.buffer.text(), "1. one\r\n2. two\r\n");
            e.insert("!", false);
            e.undo();
            assert_eq!(e.buffer.text(), "1. one\r\n2. two\r\n");
            e.undo();
            assert_eq!(e.buffer.text(), src);
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn flags_follow_the_selection_and_edits(cx: &mut TestAppContext) {
        let w = editor(cx, "# Title\n\nsome **bold** text\n\n- [ ] task\n");
        let t = text(cx, w);
        let flags = |cx: &mut TestAppContext, p: usize| {
            select(cx, w, p, p);
            w.update(cx, |e, _, _| e.format_flags()).unwrap()
        };
        assert_eq!(flags(cx, 3).heading(), 1);
        assert_eq!(flags(cx, t.find("old").unwrap()), F::BOLD);
        assert_eq!(
            flags(cx, t.find("task").unwrap()),
            F::BULLETED_LIST | F::TASK_LIST
        );
        // An edit drops the cached flags even though the selection is the
        // same offset.
        let p = t.find("old").unwrap();
        select(cx, w, p, p);
        w.update(cx, |e, _, _| {
            assert_eq!(e.format_flags(), F::BOLD);
            e.run_command(Command::Bold);
            let p = e.view.caret;
            e.view.anchor = p;
            assert_eq!(e.format_flags(), F::NONE);
            e.toggle_view_mode();
            assert_eq!(e.format_flags(), F::NONE);
            assert_eq!(e.buffer.text(), "# Title\n\nsome bold text\n\n- [ ] task\n");
        })
        .unwrap();
        // Source Mode reads the same state.
        let p = t.find("task").unwrap();
        select(cx, w, p, p);
        assert_eq!(
            w.update(cx, |e, _, _| e.format_flags()).unwrap(),
            F::BULLETED_LIST | F::TASK_LIST
        );
    }

    #[gpui_kit::test]
    fn inline_commands_do_nothing_in_a_code_block(cx: &mut TestAppContext) {
        let w = editor(cx, "```\ncode\n```\n");
        select(cx, w, 5, 5);
        w.update(cx, |e, _, _| {
            e.run_command(Command::Bold);
            assert_eq!(e.buffer.text(), "```\ncode\n```\n");
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn inline_commands_parse_in_the_whole_block(cx: &mut TestAppContext) {
        // Found by the Neon review: the selected line alone parsed a deep
        // list item as code and missed spans crossing a line break, so
        // Bold double-wrapped instead of unwrapping.
        for (src, needle, want) in [
            (
                "- a\n  - b\n    - **bold**\n",
                "old",
                "- a\n  - b\n    - bold\n",
            ),
            ("**one\ntwo**\n", "ne", "one\ntwo\n"),
        ] {
            let w = editor(cx, src);
            let p = src.find(needle).unwrap();
            select(cx, w, p, p);
            w.update(cx, |e, _, _| {
                assert!(e.format_flags().contains(F::BOLD), "{src:?}");
                e.run_command(Command::Bold);
                assert_eq!(e.buffer.text(), want);
                // The same in Source Mode.
                e.undo();
                e.toggle_view_mode();
                e.view.anchor = p;
                e.view.caret = p;
                e.run_command(Command::Bold);
                assert_eq!(e.buffer.text(), want);
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn source_mode_front_matter_takes_no_formatting(cx: &mut TestAppContext) {
        // Found by the Neon review: in Source Mode the Ribbon showed
        // Heading 2 in Front Matter, and Bold wrote into its YAML.
        let doc = "---\ntitle: x\n---\n";
        let w = editor(cx, doc);
        select(cx, w, 6, 6);
        w.update(cx, |e, _, _| {
            e.set_view_mode(ViewMode::Source);
            assert_eq!(e.format_flags(), F::CODE_BLOCK);
            e.run_command(Command::Bold);
            e.run_command(Command::Italic);
            assert_eq!(e.buffer.text(), doc);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn front_matter_with_a_blank_line_takes_no_formatting(cx: &mut TestAppContext) {
        // Found by the Greptile review: Source Mode took the lines around
        // the caret, which stop at a blank line inside Front Matter, so
        // Bold wrapped a value in its metadata.
        for doc in [
            "---\ntitle: x\n\nname: value\n---\n\nbody\n",
            "+++\ntitle = 'x'\n\nname = 'value'\n+++\n\nbody\n",
            "---\r\ntitle: x\r\n\r\nname: value\r\n---",
        ] {
            let p = doc.find("value").unwrap();
            let fence = doc.rfind(['-', '+']).unwrap() + 1;
            let w = editor(cx, doc);
            for mode in [ViewMode::Source, ViewMode::Live] {
                for (a, c) in [(p, p + 5), (p, p), (fence, fence)] {
                    w.update(cx, |e, _, _| {
                        e.set_view_mode(mode);
                        e.view.anchor = a;
                        e.view.caret = c;
                        assert_eq!(e.format_flags(), F::CODE_BLOCK, "{doc:?} {mode:?} {c}");
                        for cmd in [Command::Bold, Command::Italic, Command::InlineCode] {
                            e.run_command(cmd);
                        }
                        assert_eq!(e.buffer.text(), doc, "{mode:?}");
                    })
                    .unwrap();
                }
            }
            // The body after it still takes formatting.
            let body = doc.find("body");
            if let Some(b) = body {
                w.update(cx, |e, _, _| {
                    e.set_view_mode(ViewMode::Source);
                    e.view.anchor = b;
                    e.view.caret = b + 4;
                    e.run_command(Command::Bold);
                    assert!(e.buffer.text().ends_with("**body**\n"), "{doc:?}");
                })
                .unwrap();
            }
        }
    }

    /// Source Mode guessed a block from the non-blank lines around the
    /// caret: code after a blank line in a fence took formatting, and a
    /// block over 64 lines from the caret was cut short.
    #[gpui_kit::test]
    fn source_mode_finds_the_same_blocks_as_live_preview(cx: &mut TestAppContext) {
        let doc = format!(
            "# T\npara\n\n```rust\na\n\nb\n```\n\n- x\n\n  y\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n{}",
            "long\n".repeat(200)
        );
        let w = editor(cx, &doc);
        w.update(cx, |e, _, _| {
            let all = |e: &mut Editor| -> Vec<_> {
                (0..=doc.len())
                    .map(|p| (e.block_around(p), e.format_flags_at(p..p)))
                    .collect()
            };
            e.set_view_mode(ViewMode::Live);
            let live = all(e);
            e.set_view_mode(ViewMode::Source);
            assert_eq!(all(e), live);
            let b = doc.find("b\n```").unwrap();
            (e.view.anchor, e.view.caret) = (b, b + 1);
            e.run_command(Command::Bold);
            assert_eq!(e.buffer.text(), doc, "code takes no formatting");
        })
        .unwrap();
    }

    /// Found by the Neon review: in Source Mode each key parsed the whole
    /// block at the caret, which may be a 5 MB list.
    #[gpui_kit::test]
    fn a_large_block_is_read_only_near_the_caret_in_source_mode(cx: &mut TestAppContext) {
        let doc = "- some **bold** text\n".repeat(super::LARGE_BLOCK / 20);
        let w = editor(cx, &doc);
        w.update(cx, |e, _, _| {
            e.set_view_mode(ViewMode::Source);
            for p in [0, doc.len() / 2, doc.len() - 1] {
                let line = e.buffer.line_start(e.buffer.line_of(p));
                let flags = e.format_flags_at(line + 9..line + 9);
                assert_eq!(flags, F::BOLD | F::BULLETED_LIST);
                let (_, read) = e.view.format_cache.block.as_ref().unwrap();
                assert!(read.range().len() <= 21 * (2 * super::NEAR_LINES + 1));
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_caret_in_the_indentation_belongs_to_the_block(cx: &mut TestAppContext) {
        // Found by the Neon review: Home in an indented code block lost the
        // code-block state, so Bold edited the code.
        let w = editor(cx, "para\n\n    code\n");
        select(cx, w, 6, 6);
        w.update(cx, |e, _, _| {
            assert_eq!(e.format_flags(), F::CODE_BLOCK);
            e.run_command(Command::Bold);
            assert_eq!(e.buffer.text(), "para\n\n    code\n");
        })
        .unwrap();
        let w = editor(cx, "  # Title\n");
        select(cx, w, 0, 0);
        assert_eq!(
            w.update(cx, |e, _, _| e.format_flags()).unwrap().heading(),
            1
        );
    }

    #[gpui_kit::test]
    fn the_parsed_block_is_reused_only_while_it_is_current(cx: &mut TestAppContext) {
        let w = editor(cx, "- [ ] a\n- b\n");
        let flags = |cx: &mut TestAppContext, p: usize| {
            select(cx, w, p, p);
            w.update(cx, |e, _, _| e.format_flags()).unwrap()
        };
        assert_eq!(flags(cx, 7), F::BULLETED_LIST | F::TASK_LIST);
        assert_eq!(flags(cx, 11), F::BULLETED_LIST);
        w.update(cx, |e, _, _| {
            e.view.anchor = 0;
            e.view.caret = 12;
            e.run_command(Command::NumberedList);
        })
        .unwrap();
        assert_eq!(flags(cx, 9), F::NUMBERED_LIST);
    }

    #[gpui_kit::test]
    fn read_only_documents_ignore_commands(cx: &mut TestAppContext) {
        let w = editor(cx, "word\n");
        w.update(cx, |e, _, _| {
            e.read_only = Some("read-only".into());
            e.view.caret = 2;
            e.view.anchor = 2;
            e.run_command(Command::Bold);
            assert_eq!(e.buffer.text(), "word\n");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn ribbon_re_renders_only_when_the_flags_change(cx: &mut TestAppContext) {
        let w = editor(cx, "**b** plain\n");
        let ribbon = cx.new(|_| Ribbon::new());
        let notes = std::rc::Rc::new(std::cell::Cell::new(0));
        let n = notes.clone();
        let _sub = cx.update(|cx| cx.observe(&ribbon, move |_, _| n.set(n.get() + 1)));
        let e = w.root(cx).unwrap();
        let sync = |cx: &mut TestAppContext, p: usize| {
            select(cx, w, p, p);
            ribbon.update(cx, |r, cx| r.refresh(Some(&e), cx));
            cx.run_until_parked();
        };
        sync(cx, 2);
        assert_eq!(notes.get(), 1);
        sync(cx, 3); // still bold
        assert_eq!(notes.get(), 1);
        sync(cx, 8); // plain
        assert_eq!(notes.get(), 2);
        sync(cx, 9);
        assert_eq!(notes.get(), 2);
        assert_eq!(ribbon.read_with(cx, |r, _| r.flags()), F::NONE);
    }

    #[gpui_kit::test]
    fn table_tools_appear_only_in_a_table(cx: &mut TestAppContext) {
        use super::RibbonTab;
        let doc = "para\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let w = editor(cx, doc);
        let ribbon = cx.new(|_| Ribbon::new());
        let e = w.root(cx).unwrap();
        let sync = |cx: &mut TestAppContext, p: usize| {
            select(cx, w, p, p);
            ribbon.update(cx, |r, cx| r.refresh(Some(&e), cx));
        };
        sync(cx, 2);
        ribbon.update(cx, |r, cx| {
            assert_eq!(r.table(), None);
            // No Table Tools to show outside a table.
            r.show_tab(RibbonTab::Table, cx);
            assert_eq!(r.tab(), RibbonTab::Home);
            assert!(super::PARAGRAPH_BUTTONS.iter().all(|b| r.home_enabled(b)));
        });
        sync(cx, doc.find("1 |").unwrap() + 1);
        ribbon.update(cx, |r, cx| {
            let t = r.table().expect("the caret is in a table");
            assert_eq!((t.rows, t.cols), (2, 2));
            assert!(t.can_delete_rows && t.can_delete_cols);
            r.show_tab(RibbonTab::Table, cx);
            assert_eq!(r.tab(), RibbonTab::Table);
            // In a cell, the block commands are off and the inline ones on.
            assert!(super::PARAGRAPH_BUTTONS.iter().all(|b| !r.home_enabled(b)));
            assert!(super::FONT_BUTTONS.iter().all(|b| r.home_enabled(b)));
        });
        // Leaving the table hides Table Tools and shows Home again.
        sync(cx, 2);
        ribbon.update(cx, |r, _| {
            assert_eq!(r.table(), None);
            assert_eq!(r.tab(), RibbonTab::Home);
        });
        // A table command from the Ribbon's Action is one undo step.
        sync(cx, doc.find("1 |").unwrap() + 1);
        let cx = &mut gpui_kit::VisualTestContext::from_window(w.into(), cx);
        w.update(cx, |e, window, cx| window.focus(&e.view.focus, cx))
            .unwrap();
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(super::InsertRowBelow), cx);
        });
        w.update(cx, |e, _, _| {
            assert_eq!(e.buffer.text().lines().count(), 6);
            e.undo();
            assert_eq!(e.buffer.text(), doc);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn table_tools_hide_in_reading_mode(cx: &mut TestAppContext) {
        use super::RibbonTab;
        let doc = "para\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let w = editor(cx, doc);
        let ribbon = cx.new(|_| Ribbon::new());
        let e = w.root(cx).unwrap();
        let at = doc.find("1 |").unwrap() + 1;
        select(cx, w, at, at);
        ribbon.update(cx, |r, cx| {
            r.refresh(Some(&e), cx);
            assert!(r.table().is_some());
            r.show_tab(RibbonTab::Table, cx);
            assert_eq!(r.tab(), RibbonTab::Table);
        });
        w.update(cx, |e, _, _| e.toggle_reading_mode()).unwrap();
        ribbon.update(cx, |r, cx| {
            r.refresh(Some(&e), cx);
            // The caret is still in the table, but Table Tools is gone and
            // cannot be shown.
            assert_eq!(r.table(), None);
            assert_eq!(r.tab(), RibbonTab::Home);
            r.show_tab(RibbonTab::Table, cx);
            assert_eq!(r.tab(), RibbonTab::Home);
        });
        // Back in Live Preview it returns.
        w.update(cx, |e, _, _| e.toggle_reading_mode()).unwrap();
        ribbon.update(cx, |r, cx| {
            r.refresh(Some(&e), cx);
            assert!(r.table().is_some());
        });
    }

    #[gpui_kit::test]
    fn shortcuts_dispatch_the_ribbon_actions(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let w = editor(cx, "word\n");
        let cx = &mut gpui_kit::VisualTestContext::from_window(w.into(), cx);
        w.update(cx, |e, window, cx| {
            e.view.caret = 2;
            e.view.anchor = 2;
            window.focus(&e.view.focus, cx);
        })
        .unwrap();
        let m = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        cx.simulate_keystrokes(&format!("{m}-b"));
        assert_eq!(text(cx, w), "**word**\n");
        cx.simulate_keystrokes(&format!("{m}-2"));
        assert_eq!(text(cx, w), "## **word**\n");
        cx.simulate_keystrokes(&format!("{m}-0 {m}-b"));
        assert_eq!(text(cx, w), "word\n");
    }

    /// PRD 4.7: every Ribbon command is reachable from the keyboard. Each
    /// button's Action, and each heading level in the dropdown, has a
    /// binding that a focused Editor in a Workspace resolves to that same
    /// Action, with the app's other bindings in place to shadow it.
    #[gpui_kit::test]
    fn every_ribbon_command_has_a_working_shortcut(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::{AppContext as _, VisualTestContext};
        super::init_for_tests(cx);
        cx.update(|cx| {
            crate::workspace::bind_keys(cx);
            bind_keys(cx);
        });
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let ws = cx.new(|cx| crate::workspace::Workspace::new(None, vec![], window, cx));
            *keep.borrow_mut() = Some(ws.clone());
            gpui_kit::base::Root::new(ws, window, cx)
        });
        let ws = slot.borrow().clone().unwrap();
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        let editor = ws.read_with(&vcx, |ws, _| ws.active_editor().cloned().unwrap());
        let focus = editor.read_with(&vcx, |e, _| e.view.focus.clone());
        vcx.update(|window, cx| window.focus(&focus, cx));
        vcx.run_until_parked();
        let fired: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>> = Default::default();
        let log = fired.clone();
        let _watch = vcx.update(|_, cx| {
            cx.observe_keystrokes(move |ev, _, _| {
                if let Some(a) = &ev.action {
                    log.borrow_mut().push(a.name());
                }
            })
        });
        let tables = super::TABLE_GROUPS
            .iter()
            .flat_map(|g| g.2.iter())
            .map(|b| (b.label, (b.action)()));
        let inserts = super::INSERT_GROUPS
            .iter()
            .flat_map(|g| g.2.iter())
            .map(|b| (b.label, (b.action)()));
        let view = [
            (ViewMode::Live, ViewMode::Source),
            (ViewMode::Live, ViewMode::Reading),
        ]
        .map(|(from, to)| (to.label(), super::mode_action(from, to)));
        let actions = super::FONT_BUTTONS
            .iter()
            .chain(super::PARAGRAPH_BUTTONS)
            .map(|b| (b.label, (b.action)()))
            .chain(
                super::HEADING_LEVELS.map(|l| (super::heading_label(l), super::heading_action(l))),
            )
            .chain(tables)
            .chain(inserts)
            .chain(view)
            .chain([
                (
                    "Insert Table",
                    Box::new(super::InsertTable) as Box<dyn gpui_kit::Action>,
                ),
                (super::CSV_TO_TABLE.label, (super::CSV_TO_TABLE.action)()),
                ("Code Block", Box::new(super::InsertCodeBlock)),
                ("Focus Mode", Box::new(super::ToggleFocusMode)),
                ("File Tree", Box::new(super::ToggleFileTree)),
                ("Outline", Box::new(super::ToggleOutline)),
            ]);
        let mut n = 0;
        for (label, action) in actions {
            // The last binding takes precedence.
            let binding =
                vcx.update(|window, _| window.bindings_for_action_in(&*action, &focus).pop());
            let Some(binding) = binding else {
                panic!("{label}: no key binding");
            };
            fired.borrow_mut().clear();
            for k in binding.keystrokes() {
                vcx.dispatch_keystroke(w.into(), k.inner().clone());
            }
            assert_eq!(*fired.borrow(), [action.name()], "{label}");
            // Close what the command opened (the Link and Image dialogs),
            // and leave Reading Mode, so the next one reaches the Editor.
            vcx.update(|window, cx| {
                window.close_all_dialogs(cx);
                window.focus(&focus, cx);
            });
            editor.update(&mut vcx, |e, _| e.set_view_mode(ViewMode::Live));
            vcx.run_until_parked();
            n += 1;
        }
        assert_eq!(
            n,
            11 + 7 + 12 + 6 + 2 + 6,
            "the Font and Paragraph buttons, 7 heading levels, Table Tools, Insert, \
             two View Modes, and Insert Table, CSV/TSV to Table, Code Block, Focus Mode, \
             File Tree and Outline"
        );
    }

    #[gpui_kit::test]
    fn the_view_tab_shows_the_mode_and_locks_editing_in_reading_mode(cx: &mut TestAppContext) {
        use super::RibbonTab;
        let w = editor(cx, "word\n");
        let ribbon = cx.new(|_| Ribbon::new());
        let e = w.root(cx).unwrap();
        let sync = |cx: &mut TestAppContext| ribbon.update(cx, |r, cx| r.refresh(Some(&e), cx));
        sync(cx);
        ribbon.update(cx, |r, cx| {
            assert_eq!(r.view_state(), (true, ViewMode::Live, false, None));
            assert!(r.enabled());
            r.show_tab(RibbonTab::View, cx);
            assert_eq!(r.tab(), RibbonTab::View);
        });
        w.update(cx, |e, _, _| {
            e.toggle_reading_mode();
            e.toggle_focus_mode();
        })
        .unwrap();
        sync(cx);
        ribbon.update(cx, |r, cx| {
            assert_eq!(r.view_state(), (true, ViewMode::Reading, true, None));
            // Every editing button is off; the View tab stays on.
            assert!(!r.enabled());
            assert!(super::FONT_BUTTONS.iter().all(|b| !r.home_enabled(b)));
            r.set_tree(Some(true), cx);
            assert_eq!(r.view_state().3, Some(true));
        });
        // The mode buttons dispatch the toggle that leads to their mode.
        let name = |from, to| super::mode_action(from, to).name();
        assert_eq!(
            name(ViewMode::Reading, ViewMode::Live),
            "markaround::ToggleReadingMode"
        );
        assert_eq!(
            name(ViewMode::Source, ViewMode::Live),
            "markaround::ToggleSourceMode"
        );
        assert_eq!(
            name(ViewMode::Reading, ViewMode::Source),
            "markaround::ToggleSourceMode"
        );
        assert_eq!(
            name(ViewMode::Source, ViewMode::Reading),
            "markaround::ToggleReadingMode"
        );
        w.update(cx, |e, _, _| e.toggle_view_mode()).unwrap();
        sync(cx);
        ribbon.update(cx, |r, _| {
            assert_eq!(r.view_state().1, ViewMode::Source);
            assert!(r.enabled());
        });
        // No Document: nothing to show.
        ribbon.update(cx, |r, cx| {
            r.refresh(None, cx);
            assert_eq!(r.view_state(), (false, ViewMode::Live, false, Some(true)));
        });
    }

    #[gpui_kit::test]
    fn view_shortcuts_switch_modes_and_focus(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let w = editor(cx, "word\n");
        let cx = &mut gpui_kit::VisualTestContext::from_window(w.into(), cx);
        w.update(cx, |e, window, cx| window.focus(&e.view.focus, cx))
            .unwrap();
        let m = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        let mode = |cx: &mut gpui_kit::VisualTestContext| {
            w.update(cx, |e, _, _| (e.view.mode, e.view.focus_mode))
                .unwrap()
        };
        cx.simulate_keystrokes(&format!("{m}-shift-e"));
        assert_eq!(mode(cx), (ViewMode::Reading, false));
        // Edits are refused, shortcuts included.
        cx.simulate_keystrokes(&format!("{m}-b"));
        assert_eq!(text(cx, w), "word\n");
        cx.simulate_keystrokes(&format!("{m}-e"));
        assert_eq!(mode(cx), (ViewMode::Source, false));
        cx.simulate_keystrokes(&format!("{m}-e"));
        assert_eq!(mode(cx), (ViewMode::Live, false));
        cx.simulate_keystrokes(&format!("{m}-alt-shift-f"));
        assert_eq!(mode(cx), (ViewMode::Live, true));
        cx.simulate_keystrokes(&format!("{m}-shift-e {m}-shift-e"));
        assert_eq!(mode(cx), (ViewMode::Live, true));
    }
}

/// Kept apart from `tests`, whose `gpui_kit::*` glob shadows `#[test]`.
#[cfg(test)]
#[allow(clippy::string_slice)]
mod round_trip {
    use super::plan;
    use markaround_syntax::commands::Command;
    use markaround_text::Buffer;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(2000)
        ))]
        /// A command through the Buffer changes only bytes inside its
        /// replaced range, keeps the BOM and line breaks, and undo gives
        /// back the file byte for byte (ADR-0002).
        #[test]
        fn commands_round_trip_through_the_buffer(
            parts in prop::collection::vec(prop::sample::select(vec![
                "word", " ", "é", "\n", "\r\n", "- ", "1. ", "> ", "## ", "**", "`", "[ ] ",
            ]), 0..20),
            bom in any::<bool>(),
            whole in any::<bool>(),
            a in 0usize..120, b in 0usize..120,
            cmd in prop::sample::select(vec![
                Command::Bold, Command::Italic, Command::Strikethrough, Command::InlineCode,
                Command::ClearFormatting, Command::Heading(0), Command::Heading(2),
                Command::Blockquote, Command::BulletedList, Command::NumberedList,
                Command::TaskList, Command::Indent, Command::Outdent,
            ]),
        ) {
            let mut bytes = if bom { b"\xEF\xBB\xBF".to_vec() } else { vec![] };
            bytes.extend_from_slice(parts.concat().as_bytes());
            let mut buf = Buffer::open(&bytes).unwrap();
            let snap = |o: usize| {
                let mut o = o.min(buf.len_bytes());
                while !buf.is_caret_boundary(o) {
                    o -= 1;
                }
                o
            };
            let (anchor, caret) = (snap(a), snap(b));
            // With and without a block context widening the region.
            let context = whole.then(|| 0..buf.len_bytes());
            let Some((range, with, na, nc)) = plan(&buf, cmd, anchor, caret, context) else {
                return Ok(());
            };
            let old = buf.text();
            buf.replace(range.clone(), &with).unwrap();
            buf.commit_group();
            let new = buf.text();
            prop_assert_eq!(&old[..range.start], &new[..range.start]);
            prop_assert_eq!(&old[range.end..], &new[range.start + with.len()..]);
            prop_assert_eq!(new.matches('\n').count(), old.matches('\n').count());
            prop_assert_eq!(new.matches("\r\n").count(), old.matches("\r\n").count());
            prop_assert_eq!(buf.has_bom(), bom);
            prop_assert!(buf.is_caret_boundary(na) && buf.is_caret_boundary(nc));
            buf.undo();
            prop_assert_eq!(buf.save_bytes(), bytes);
            prop_assert!(!buf.is_dirty());
        }
    }
}
