//! The Ribbon's Home tab in Compact display mode (PRD 4.5), and the GPUI
//! Actions behind it. Each button dispatches the same Action as its
//! shortcut, to the active Editor; the Editor runs the command as one undo
//! step of minimal text edits (`markaround_syntax::commands`, ADR-0002).
//!
//! Live state: the Ribbon observes the active Editor. Whenever the Editor
//! notifies (an edit, a caret move), and before the frame is drawn, the
//! Ribbon asks it for the `ActiveFormatFlags` at its selection (cached per
//! selection and dropped on every edit). The Ribbon is a cached view and
//! re-renders only when the flags change.

use crate::live::ViewMode;
use crate::Editor;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::toolbar::{Toolbar, ToolbarGroup};
use gpui_kit::component::{Disableable as _, Icon, Selectable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use markaround_syntax::commands::{self, Command};
use markaround_syntax::format::{ActiveFormatFlags as F, BlockFormat};
use markaround_syntax::BlockKind;
use std::borrow::Cow;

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
        Outdent
    ]
);

/// The Ribbon's height in Compact mode: one row.
const RIBBON_H: f32 = 34.0;

/// Lines looked at on each side of the caret in Source Mode, which keeps no
/// block index (see `Editor::format_flags`).
const SOURCE_SCAN: usize = 64;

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
        ListIndentDecrease
    ]
);

/// The app's SVG icons: the Ribbon's, then gpui-kit's own component icons.
pub(crate) struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = RibbonIcons.load(path)? {
            return Ok(Some(bytes));
        }
        assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = assets::Assets.list(path)?;
        paths.extend(RibbonIcons.list(path)?);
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
    ]);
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
    on::<Outdent, _>(el, cx, Command::Outdent)
}

fn heading_action(level: u8) -> Box<dyn Action> {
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

fn heading_label(level: u8) -> &'static str {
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
}

impl Editor {
    /// Run a Home command as one undo step.
    pub(crate) fn run_command(&mut self, cmd: Command) {
        if self.read_only.is_some() {
            return;
        }
        self.end_composition();
        // Inside a code block, Markdown delimiters are text.
        if cmd.is_inline() && self.format_flags().contains(F::CODE_BLOCK) {
            return;
        }
        // In a table cell, a block command would write at the row's line
        // start (into the cell, or breaking the table): only inline ones.
        if !cmd.is_inline() && self.cell_cursor().is_some() {
            return;
        }
        let sel = self.sel();
        let context = match (self.block_around(sel.start), self.block_around(sel.end)) {
            (Some((a, _)), Some((b, _))) => Some(a.start..b.end.max(a.end)),
            (Some((a, _)), None) | (None, Some((a, _))) => Some(a),
            (None, None) => None,
        };
        let Some((range, with, anchor, caret)) =
            plan(&self.buffer, cmd, self.anchor, self.caret, context)
        else {
            return;
        };
        let Some(landed) = self.splice(range.clone(), &with, true) else {
            return;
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
            self.anchor = anchor;
            self.caret = caret;
        }
    }

    /// The formatting at the selection, for the Ribbon. Cached until the
    /// selection, the View Mode or the text changes (`after_edit` drops it).
    pub(crate) fn format_flags(&mut self) -> F {
        let key = (self.anchor, self.caret, self.live.mode);
        if let Some((k, f)) = self.format_cache.flags {
            if k == key {
                return f;
            }
        }
        let f = self.compute_format_flags();
        self.format_cache.flags = Some((key, f));
        f
    }

    /// The top-level block holding `p` (Document range), and its kind when
    /// the block index knows it.
    ///
    /// Live Preview reads the block index; a caret in the indentation
    /// before a block, or just after the Document's last character, still
    /// belongs to it. Source Mode keeps no block index: it takes the run of
    /// non-blank lines around `p`, a bounded approximation (a fenced code
    /// block with blank lines inside can fool it).
    fn block_around(&mut self, p: usize) -> Option<(std::ops::Range<usize>, Option<BlockKind>)> {
        if self.live.mode == ViewMode::Source {
            let line = self.buffer.line_of(p);
            let last_line = self.buffer.len_lines().saturating_sub(1);
            let blank = |l: usize| self.buffer.line_text(l).trim().is_empty();
            if blank(line) {
                return None;
            }
            let mut first = line;
            while first > 0 && line - first < SOURCE_SCAN && !blank(first - 1) {
                first -= 1;
            }
            let mut last = line;
            while last < last_line && last - line < SOURCE_SCAN && !blank(last + 1) {
                last += 1;
            }
            return Some((
                self.buffer.line_start(first)..self.buffer.line_end(last),
                None,
            ));
        }
        let line = self.buffer.line_of(p);
        let line_end = self.buffer.line_end(line);
        let indent_end = self.buffer.line_start(line)
            + self
                .buffer
                .line_text(line)
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
        let idx = self.block_index()?;
        let b = idx
            .block_at(p)
            .or_else(|| {
                p.checked_sub(1)
                    .and_then(|q| idx.block_at(q))
                    .filter(|b| b.range.end == p)
            })
            .or_else(|| {
                // In the indentation before a block that starts later on
                // this line.
                (p <= indent_end)
                    .then(|| idx.block_at(indent_end))
                    .flatten()
                    .filter(|b| b.range.start <= line_end.max(indent_end))
            })?;
        Some((b.range.clone(), Some(b.kind)))
    }

    fn compute_format_flags(&mut self) -> F {
        let sel = self.sel();
        let Some((range, kind)) = self.block_around(sel.start) else {
            return F::NONE;
        };
        // The block index already knows these blocks hold no formatting.
        match kind {
            Some(BlockKind::CodeBlock) => return F::CODE_BLOCK,
            Some(BlockKind::Rule | BlockKind::Html | BlockKind::MathBlock) => return F::NONE,
            _ => {}
        }
        // An indented code block's range begins after its indent.
        let from = self.buffer.line_start(self.buffer.line_of(range.start));
        let mode = self.live.mode;
        let cached = self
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
        self.format_cache.block = Some((mode, f));
        flags
    }
}

/// The Home tab, in Compact mode: one row of buttons.
pub(crate) struct Ribbon {
    flags: F,
    /// An editable Document is active.
    enabled: bool,
    /// The active Editor, which the buttons' Actions go to. Read when a
    /// button is clicked, so changing it needs no re-render.
    target: Option<FocusHandle>,
    /// The Editor being followed, and the observation that refreshes the
    /// flags whenever it notifies.
    watching: Option<(EntityId, Subscription)>,
}

impl Ribbon {
    pub(crate) fn new() -> Self {
        Self {
            flags: F::NONE,
            enabled: false,
            target: None,
            watching: None,
        }
    }

    /// Follow `editor`, the window's active one. Called on every Workspace
    /// render; only a change of Editor does anything. The first look at a
    /// new Editor is deferred until the frame being drawn is done, since a
    /// notify during the draw would not reach this cached view.
    pub(crate) fn follow(this: &Entity<Self>, editor: Option<&Entity<Editor>>, cx: &mut App) {
        let id = editor.map(|e| e.entity_id());
        if this.read(cx).watching.as_ref().map(|w| w.0) == id {
            return;
        }
        let editor = editor.cloned();
        this.update(cx, |r, cx| {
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

    /// Show the state of `editor`, re-rendering only if the flags or the
    /// enabled state changed.
    pub(crate) fn refresh(&mut self, editor: Option<&Entity<Editor>>, cx: &mut Context<Self>) {
        let (flags, enabled, target) = match editor {
            Some(e) => e.update(cx, |e, _| {
                (
                    e.format_flags(),
                    e.read_only.is_none(),
                    Some(e.focus.clone()),
                )
            }),
            None => (F::NONE, false, None),
        };
        self.target = target;
        if (self.flags, self.enabled) != (flags, enabled) {
            self.flags = flags;
            self.enabled = enabled;
            cx.notify();
        }
    }

    /// The Ribbon as a cached view: laid out at a fixed height and only
    /// re-rendered when `sync` notifies it.
    ///
    /// Not cached while assistive technology is connected: GPUI does not
    /// replay a reused view's accessibility nodes, so a cached Ribbon
    /// would drop out of the tree on every frame it was not re-rendered
    /// (found by the Neon review).
    pub(crate) fn view(this: &Entity<Self>, window: &Window) -> AnyElement {
        if window.is_a11y_active() {
            return div()
                .w_full()
                .h(px(RIBBON_H))
                .flex_shrink_0()
                .child(this.clone())
                .into_any_element();
        }
        this.clone()
            .cached(
                StyleRefinement::default()
                    .w_full()
                    .h(px(RIBBON_H))
                    .flex_shrink_0(),
            )
            .into_any_element()
    }

    #[cfg(test)]
    pub(crate) fn flags(&self) -> F {
        self.flags
    }

    /// Run `action` on the active Editor and give it the keyboard back.
    fn dispatch(&self, action: &dyn Action, window: &mut Window, cx: &mut App) {
        if let Some(t) = &self.target {
            t.dispatch_action(action, window, cx);
            window.focus(t, cx);
        }
    }

    fn button(&self, b: &HomeButton, f: F, cx: &mut Context<Self>) -> Button {
        let action = (b.action)();
        Button::new(b.id)
            .ghost()
            .icon(Icon::new(b.icon))
            .accessibility_label(b.label)
            .tooltip_with_action(b.label, &*action, Some("Editor"))
            .when_some((b.active)(f), |b, on| b.selected(on).toggled(on))
            .disabled(!self.enabled)
            .on_click(cx.listener(move |r, _, window, cx| r.dispatch(&*action, window, cx)))
    }
}

/// One Home-tab button: its Action is the one its shortcut runs.
pub(crate) struct HomeButton {
    id: &'static str,
    icon: assets::IconName,
    pub(crate) label: &'static str,
    pub(crate) action: fn() -> Box<dyn Action>,
    /// Shown pressed when this returns `Some(true)`; `None` for a plain button.
    active: fn(F) -> Option<bool>,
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
    }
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
    home(
        "quote",
        assets::IconName::TextQuote,
        "Blockquote",
        || Box::new(Blockquote),
        |f| Some(f.contains(F::BLOCKQUOTE)),
    ),
    home(
        "bullets",
        assets::IconName::List,
        "Bulleted List",
        || Box::new(BulletedList),
        |f| Some(f.contains(F::BULLETED_LIST) && !f.contains(F::TASK_LIST)),
    ),
    home(
        "numbers",
        assets::IconName::ListOrdered,
        "Numbered List",
        || Box::new(NumberedList),
        |f| Some(f.contains(F::NUMBERED_LIST) && !f.contains(F::TASK_LIST)),
    ),
    home(
        "tasks",
        assets::IconName::ListTodo,
        "Task List",
        || Box::new(TaskList),
        |f| Some(f.contains(F::TASK_LIST)),
    ),
    home(
        "outdent",
        assets::IconName::ListIndentDecrease,
        "Outdent",
        || Box::new(Outdent),
        |_| None,
    ),
    home(
        "indent",
        assets::IconName::ListIndentIncrease,
        "Indent",
        || Box::new(Indent),
        |_| None,
    ),
];

/// The heading dropdown's entries, in order: Paragraph, then Heading 1-6.
pub(crate) const HEADING_LEVELS: std::ops::RangeInclusive<u8> = 0..=6;

impl Render for Ribbon {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = self.flags;
        let level = f.heading();
        let me = cx.entity().downgrade();
        let heading = Button::new("heading")
            .ghost()
            .label(heading_label(level))
            .dropdown_caret(true)
            .accessibility_label(format!("Heading level: {}", heading_label(level)))
            .tooltip("Heading level")
            .disabled(!self.enabled)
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
                    menu = menu.menu_with_check(heading_label(l), l == level, heading_action(l));
                }
                menu
            });
        let mut font = ToolbarGroup::new("font").label("Font");
        for b in FONT_BUTTONS {
            font = font.child(self.button(b, f, cx));
        }
        let mut paragraph = ToolbarGroup::new("paragraph")
            .label("Paragraph")
            .content(heading);
        for b in PARAGRAPH_BUTTONS {
            paragraph = paragraph.child(self.button(b, f, cx));
        }
        div()
            .size_full()
            .flex()
            .items_center()
            .px_2()
            .bg(rgb(0xf6f8fa))
            .border_b_1()
            .border_color(rgb(0xd0d7de))
            .child(
                Toolbar::new("ribbon-home")
                    .content(font)
                    .content(div().w(px(1.)).h(px(18.)).mx_1().bg(rgb(0xd0d7de)))
                    .content(paragraph),
            )
    }
}

/// gpui-kit's theme and component state, which the Ribbon's widgets need,
/// for tests that render a Workspace.
#[cfg(test)]
pub(crate) fn init_for_tests(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|cx| {
        if !cx.has_global::<gpui_kit::component::Theme>() {
            gpui_kit::init(cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{bind_keys, Ribbon, F};
    use crate::Editor;
    use gpui_kit::{AppContext as _, TestAppContext, WindowHandle};
    use markaround_syntax::commands::Command;
    use markaround_text::Buffer;

    fn editor(cx: &mut TestAppContext, text: &str) -> WindowHandle<Editor> {
        let text = text.to_string();
        cx.add_window(move |_, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(text.as_bytes()).unwrap();
            e.live.reset();
            e
        })
    }

    fn select(cx: &mut TestAppContext, w: WindowHandle<Editor>, anchor: usize, caret: usize) {
        w.update(cx, |e, _, _| {
            e.anchor = anchor;
            e.caret = caret;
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
            e.anchor = 0;
            e.caret = 3;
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
            let p = e.caret;
            e.anchor = p;
            assert_eq!(e.format_flags(), F::NONE);
            e.toggle_view_mode();
            assert_eq!(e.format_flags(), F::NONE);
            assert_eq!(e.buffer.text(), "# Title\n\nsome bold text\n\n- [ ] task\n");
        })
        .unwrap();
        // Source Mode reads the same state from the lines around the caret.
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
                // The same in Source Mode, from the lines around the caret.
                e.undo();
                e.toggle_view_mode();
                e.anchor = p;
                e.caret = p;
                e.run_command(Command::Bold);
                assert_eq!(e.buffer.text(), want);
            })
            .unwrap();
        }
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
            e.anchor = 0;
            e.caret = 12;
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
            e.caret = 2;
            e.anchor = 2;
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
    fn shortcuts_dispatch_the_ribbon_actions(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let w = editor(cx, "word\n");
        let cx = &mut gpui_kit::VisualTestContext::from_window(w.into(), cx);
        w.update(cx, |e, window, cx| {
            e.caret = 2;
            e.anchor = 2;
            window.focus(&e.focus, cx);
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
    /// Home button's Action, and each heading level in the dropdown, has a
    /// binding that a focused Editor resolves to that same Action, with
    /// the app's other bindings in place to shadow it.
    #[gpui_kit::test]
    fn every_ribbon_command_has_a_working_shortcut(cx: &mut TestAppContext) {
        super::init_for_tests(cx);
        cx.update(|cx| {
            crate::workspace::bind_keys(cx);
            bind_keys(cx);
        });
        let w = editor(cx, "word\n");
        w.update(cx, |e, window, cx| window.focus(&e.focus, cx))
            .unwrap();
        cx.run_until_parked();
        let fired: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>> = Default::default();
        let log = fired.clone();
        let _watch = cx.update(|cx| {
            cx.observe_keystrokes(move |ev, _, _| {
                if let Some(a) = &ev.action {
                    log.borrow_mut().push(a.name());
                }
            })
        });
        let actions = super::FONT_BUTTONS
            .iter()
            .chain(super::PARAGRAPH_BUTTONS)
            .map(|b| (b.label, (b.action)()))
            .chain(
                super::HEADING_LEVELS.map(|l| (super::heading_label(l), super::heading_action(l))),
            );
        let mut n = 0;
        for (label, action) in actions {
            let binding = w
                .update(cx, |_, window, _| {
                    window.highest_precedence_binding_for_action(&*action)
                })
                .unwrap();
            let Some(binding) = binding else {
                panic!("{label}: no key binding");
            };
            fired.borrow_mut().clear();
            for k in binding.keystrokes() {
                cx.dispatch_keystroke(w.into(), k.inner().clone());
            }
            assert_eq!(*fired.borrow(), [action.name()], "{label}");
            n += 1;
        }
        assert_eq!(
            n,
            11 + 7,
            "the Font and Paragraph buttons and 7 heading levels"
        );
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
