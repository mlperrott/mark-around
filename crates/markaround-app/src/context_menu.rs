//! The menu a right click opens in the Document (Control-click too on
//! macOS), or `Shift+F10` and the Menu key at the caret.
//!
//! It holds the clipboard's commands and those for what is there: a link,
//! a footnote, a fenced code block, a Diagram, a table cell. Each runs the Action its
//! shortcut does. A click outside the selection moves the caret there
//! first, so every command acts where the menu opened; on a Diagram drawn
//! in place of its source the Diagram's own menu opens instead, and the caret stays.

use crate::edit::{
    Copy, CopyCodeBlock, CopyDiagramPng, CopyDiagramSvg, Cut, OpenDiagram, SelectAll, WrapCodeBlock,
};
use crate::live::Target;
use crate::ribbon::TABLE_GROUPS;
use crate::{Editor, Paste, PasteAsPlainText};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{
    actions, anchored, deferred, px, Action, AnyElement, App, ClipboardItem, Context, DismissEvent,
    Entity, EntityInputHandler as _, Focusable as _, IntoElement as _, KeyBinding, MouseButton,
    MouseDownEvent, ParentElement as _, Pixels, Point, Subscription, WeakEntity, Window,
};
use markaround_syntax::decorate::Note;

actions!(markaround, [ShowContextMenu]);

pub(crate) fn bind_keys(cx: &mut App) {
    let ctx = Some("Editor");
    cx.bind_keys([
        KeyBinding::new("shift-f10", ShowContextMenu, ctx),
        KeyBinding::new("menu", ShowContextMenu, ctx),
    ]);
}

/// The menu open over the Document, with the keyboard in it.
pub(crate) struct OpenMenu {
    menu: Entity<PopupMenu>,
    at: Point<Pixels>,
    view: crate::views::ViewId,
    _dismiss: Subscription,
}

/// What the context menu holds, in order.
enum Item {
    Separator,
    OpenLink(String),
    GoToNote(Note),
    CopyLink(String),
    /// Its label, the Action it runs, and whether it is on.
    Command(&'static str, Box<dyn Action>, bool),
}

/// This press opens the context menu.
pub(crate) fn opens(ev: &MouseDownEvent) -> bool {
    ev.button == MouseButton::Right
        || cfg!(target_os = "macos") && ev.button == MouseButton::Left && ev.modifiers.control
}

/// An item running `run` on the Editor. The menu goes first, giving the
/// keyboard back, so its dismissal does not take it from a dialog that
/// `run` opens.
fn item(
    label: &'static str,
    me: &WeakEntity<Editor>,
    run: impl Fn(&mut Editor, &mut Window, &mut Context<Editor>) + 'static,
) -> PopupMenuItem {
    let me = me.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        me.update(cx, |e, cx| {
            e.close_menu(window, cx);
            run(e, window, cx);
            cx.notify();
        })
        .ok();
    })
}

/// An item running `action`, as its shortcut does.
fn command(
    label: &'static str,
    me: &WeakEntity<Editor>,
    action: Box<dyn Action>,
    on: bool,
) -> PopupMenuItem {
    let run = action.boxed_clone();
    item(label, me, move |_, window, cx| {
        window.dispatch_action(run.boxed_clone(), cx);
    })
    // Shows its shortcut; the click handler is what runs.
    .action(action)
    .disabled(!on)
}

impl Editor {
    /// Show `menu` at `at` in the window, with the keyboard in it.
    pub(crate) fn show_menu(
        &mut self,
        menu: Entity<PopupMenu>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sub = cx.subscribe_in(&menu, window, |e, menu, _: &DismissEvent, window, cx| {
            // A click elsewhere has the keyboard there already.
            if menu.focus_handle(cx).contains_focused(window, cx) {
                e.close_menu(window, cx);
            } else {
                e.open_menu = None;
                cx.notify();
            }
        });
        menu.focus_handle(cx).focus(window, cx);
        self.open_menu = Some(OpenMenu {
            menu,
            at,
            view: self.view.id,
            _dismiss: sub,
        });
    }

    /// Close the open menu and give the keyboard back to the Document.
    pub(crate) fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_menu = None;
        window.focus(&self.view.focus, cx);
        cx.notify();
    }

    /// The open menu, over view `view`.
    pub(crate) fn menu_element(&self, view: crate::views::ViewId) -> Option<AnyElement> {
        let m = self.open_menu.as_ref().filter(|m| m.view == view)?;
        let menu = anchored()
            .position(m.at)
            .snap_to_window_with_margin(px(8.))
            .child(m.menu.clone());
        Some(deferred(menu).with_priority(1).into_any_element())
    }

    /// A right click at `p`: the menu for what is there.
    pub(crate) fn context_click(
        &mut self,
        p: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(block) = self.hidden_diagram_block(p) {
            self.open_diagram_menu(block, p, window, cx);
            return;
        }
        let Some(o) = self.offset_at_point(p) else {
            return;
        };
        // What the pointer is on, not what is at the caret: a click past a
        // line's end puts the caret after a link it ends with.
        let link = self.char_at_point(p).and_then(|o| self.target_at(o));
        if !self.selection_holds(p, o) {
            self.click(p, 1, false);
        }
        self.open_context_menu(link, p, window, cx);
    }

    /// The selected text or cells are at `p`, whose offset is `o`.
    fn selection_holds(&mut self, p: Point<Pixels>, o: usize) -> bool {
        if let Some((_, s)) = self.cell_selection() {
            return self.table_cell_at(p).is_some_and(|(l, _, r, c)| {
                l == s.lines_start && s.rows().contains(&r) && s.cols().contains(&c)
            });
        }
        let sel = self.sel();
        !sel.is_empty() && sel.start <= o && o <= sel.end
    }

    /// The menu at the caret, from the keyboard.
    pub(crate) fn context_menu_at_caret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(bounds) = self.view.layout.as_ref().map(|l| l.bounds) else {
            return;
        };
        let caret = self.view.caret;
        let i = self.buffer.byte_to_utf16(caret);
        let Some(c) = self.bounds_for_range(i..i, bounds, window, cx) else {
            return;
        };
        // Under its line; at the Document's edge when scrolled out of view.
        let mut at = c.bottom_left();
        at.x = at.x.max(bounds.left()).min(bounds.right());
        at.y = at.y.max(bounds.top()).min(bounds.bottom());
        let link = self.target_at(caret);
        self.open_context_menu(link, at, window, cx);
    }

    /// What the menu holds, for the caret and selection, and the link it
    /// opened on.
    fn context_items(&mut self, link: Option<Target>) -> Vec<Item> {
        let editable = !self.locked();
        let selected = !self.sel().is_empty();
        let mut items = vec![];
        match link {
            Some(Target::Link(dest)) => {
                items.extend([Item::OpenLink(dest.clone()), Item::CopyLink(dest)]);
                items.push(Item::Separator);
            }
            Some(Target::Note(note)) => items.extend([Item::GoToNote(note), Item::Separator]),
            None => {}
        }
        items.extend([
            Item::Command("Cut", Box::new(Cut), selected && editable),
            Item::Command("Copy", Box::new(Copy), selected),
            Item::Command("Paste", Box::new(Paste), editable),
            Item::Command("Paste as Plain Text", Box::new(PasteAsPlainText), editable),
            Item::Command("Select All", Box::new(SelectAll), true),
        ]);
        if self.caret_in_fenced_code() {
            items.push(Item::Separator);
            items.push(Item::Command(
                "Copy Code Block",
                Box::new(CopyCodeBlock),
                true,
            ));
            if self.caret_in_wrappable_code() {
                items.push(Item::Command(
                    "Wrap Code Block",
                    Box::new(WrapCodeBlock),
                    true,
                ));
            }
            if self.diagram_at(self.view.caret).is_some() {
                items.extend([
                    Item::Command("Open Diagram", Box::new(OpenDiagram), true),
                    Item::Command("Copy Diagram as PNG", Box::new(CopyDiagramPng), true),
                    Item::Command("Copy Diagram as SVG", Box::new(CopyDiagramSvg), true),
                ]);
            }
        }
        if let Some(t) = self.table_state().filter(|_| editable) {
            // Alignment and sorting stay on the Table Tools tab, which
            // shows while the caret is in the table.
            for (id, _, buttons) in TABLE_GROUPS {
                if matches!(*id, "rows" | "columns") {
                    items.push(Item::Separator);
                    items.extend(
                        buttons
                            .iter()
                            .map(|b| Item::Command(b.label, (b.action)(), (b.enabled)(&t))),
                    );
                }
            }
        }
        items
    }

    fn open_context_menu(
        &mut self,
        link: Option<Target>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.context_items(link);
        let me = cx.entity().downgrade();
        let focus = self.view.focus.clone();
        let menu = PopupMenu::build(window, cx, move |menu, _, _| {
            // The shortcuts shown are the Document's.
            let menu = menu.action_context(focus);
            items.into_iter().fold(menu, |m, i| match i {
                Item::Separator => m.separator(),
                Item::OpenLink(to) => m.item(item("Open Link", &me, move |e, window, cx| {
                    e.follow_link(&to, window, cx);
                })),
                Item::GoToNote(note) => {
                    let label = if note.definition {
                        "Go to Reference"
                    } else {
                        "Go to Footnote"
                    };
                    m.item(item(label, &me, move |e, _, _| {
                        e.follow_note(&note);
                    }))
                }
                Item::CopyLink(to) => m.item(item("Copy Link Address", &me, move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(to.clone()));
                })),
                Item::Command(label, action, on) => m.item(command(label, &me, action, on)),
            })
        });
        self.show_menu(menu, at, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{Item, ShowContextMenu};
    use crate::live::{Target, ViewMode};
    use crate::Editor;
    use gpui_kit::{
        point, px, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
        WindowHandle,
    };
    use markaround_text::Buffer;

    type Test = (WindowHandle<Editor>, VisualTestContext);

    fn editor(cx: &mut TestAppContext, text: &str, mode: ViewMode) -> Test {
        crate::ribbon::init_for_tests(cx);
        cx.update(|cx| {
            crate::bind_editor_keys(cx);
            crate::ribbon::bind_keys(cx);
        });
        let text = text.to_string();
        let w = cx.add_window(move |window, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(text.as_bytes()).unwrap();
            e.view.mode = mode;
            e.live.reset();
            window.focus(&e.view.focus, cx);
            e
        });
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        draw(w, &mut vcx);
        (w, vcx)
    }

    fn draw(w: WindowHandle<Editor>, vcx: &mut VisualTestContext) {
        for _ in 0..2 {
            w.update(vcx, |_, _, cx| cx.notify()).unwrap();
            vcx.run_until_parked();
        }
    }

    /// In `line`, `x` right of the start of the text.
    fn at((w, vcx): &mut Test, line: usize, x: f32) -> Point<Pixels> {
        w.update(vcx, |e, _, _| {
            let g = e.geometry_rc();
            let l = e.view.layout.as_ref().unwrap();
            let y = g.y_of(line) + g.row_h(line) / 2.;
            point(l.text_left + px(x), l.bounds.top() + px(crate::PAD + y))
        })
        .unwrap()
    }

    fn right_click(t: &mut Test, p: Point<Pixels>) {
        t.1.simulate_mouse_down(p, MouseButton::Right, Modifiers::none());
        t.1.simulate_mouse_up(p, MouseButton::Right, Modifiers::none());
        t.1.run_until_parked();
    }

    /// The commands for the caret, with those that are off in brackets.
    fn labels(t: &mut Test, link: Option<&str>) -> Vec<String> {
        let items =
            t.0.update(&mut t.1, |e, _, _| {
                e.context_items(link.map(|l| Target::Link(l.into())))
            })
            .unwrap();
        items
            .into_iter()
            .map(|i| match i {
                Item::Separator => "-".into(),
                Item::OpenLink(to) => format!("Open {to}"),
                Item::CopyLink(to) => format!("Copy {to}"),
                Item::GoToNote(n) => format!("Note {}", n.label),
                Item::Command(l, _, true) => l.into(),
                Item::Command(l, _, false) => format!("({l})"),
            })
            .collect()
    }

    fn is_open(t: &mut Test) -> bool {
        t.0.update(&mut t.1, |e, _, _| e.open_menu.is_some())
            .unwrap()
    }

    fn sel(t: &mut Test) -> (usize, usize) {
        t.0.update(&mut t.1, |e, _, _| (e.view.anchor, e.view.caret))
            .unwrap()
    }

    const CLIPBOARD: [&str; 5] = [
        "(Cut)",
        "(Copy)",
        "Paste",
        "Paste as Plain Text",
        "Select All",
    ];

    /// A right click outside the selection moves the caret there; one in
    /// it keeps it, for Cut and Copy. Escape gives the keyboard back.
    #[gpui_kit::test]
    fn a_right_click_opens_the_menu_where_it_acts(cx: &mut TestAppContext) {
        let mut t = editor(cx, "first line\nsecond line\n", ViewMode::Live);
        let p = at(&mut t, 1, 2.);
        right_click(&mut t, p);
        assert!(is_open(&mut t));
        assert_eq!(sel(&mut t), (11, 11));
        assert_eq!(labels(&mut t, None), CLIPBOARD);
        t.1.simulate_keystrokes("escape");
        t.1.run_until_parked();
        assert!(!is_open(&mut t));
        let focused =
            t.0.update(&mut t.1, |e, window, _| e.view.focus.is_focused(window))
                .unwrap();
        assert!(focused);

        t.0.update(&mut t.1, |e, _, _| e.select_range(11..17))
            .unwrap();
        draw(t.0, &mut t.1);
        right_click(&mut t, p);
        assert_eq!(sel(&mut t), (11, 17));
        // Its first item, Cut.
        t.1.simulate_keystrokes("down enter");
        t.1.run_until_parked();
        assert!(!is_open(&mut t));
        let text = t.0.update(&mut t.1, |e, _, _| e.buffer.text()).unwrap();
        assert_eq!(text, "first line\n line\n");
        let cut = t.1.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(cut.as_deref(), Some("second"));

        // Elsewhere the selection goes.
        t.0.update(&mut t.1, |e, _, _| e.select_range(0..5))
            .unwrap();
        draw(t.0, &mut t.1);
        right_click(&mut t, p);
        assert_eq!(sel(&mut t), (11, 11));
    }

    /// On a footnote, the way to the other end of it.
    #[gpui_kit::test]
    fn a_footnote_can_be_gone_to(cx: &mut TestAppContext) {
        let doc = "a[^1]\n\n[^1]: b\n";
        let mut t = editor(cx, doc, ViewMode::Live);
        let mut first = |o: usize| {
            t.0.update(&mut t.1, |e, _, _| {
                let to = e.target_at(o);
                match e.context_items(to).swap_remove(0) {
                    Item::GoToNote(n) => {
                        assert!(e.follow_note(&n));
                        Some(e.view.caret)
                    }
                    _ => None,
                }
            })
            .unwrap()
        };
        assert_eq!(first(2), doc.find('b'));
        assert_eq!(first(8), Some(1));
        assert_eq!(first(0), None);
    }

    /// Neon: closing the menu took the keyboard from where a click outside
    /// it had put it.
    #[gpui_kit::test]
    fn a_click_elsewhere_keeps_the_keyboard_there(cx: &mut TestAppContext) {
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        let (ws, mut vcx) = crate::test_support::open_workspace(cx, None, vec![]);
        let e = ws.read_with(&vcx, |ws, _| ws.active_editor().cloned().unwrap());
        let focus = e.read_with(&vcx, |e, _| e.view.focus.clone());
        vcx.update(|window, cx| window.focus(&focus, cx));
        let find = if cfg!(target_os = "macos") {
            "cmd-f"
        } else {
            "ctrl-f"
        };
        vcx.simulate_keystrokes(find);
        vcx.run_until_parked();
        // In the Find Bar, as the click on its field below leaves it.
        let field = vcx.update(|window, cx| window.focused(cx)).unwrap();
        assert!(field != focus);
        vcx.update(|window, cx| {
            e.update(cx, |e, cx| e.context_menu_at_caret(window, cx));
        });
        vcx.run_until_parked();
        assert!(e.read_with(&vcx, |e, _| e.open_menu.is_some()));
        // The menu hears of the press first, then the field takes it.
        vcx.update(|window, cx| window.focus(&field, cx));
        vcx.simulate_click(point(px(5.), px(5.)), Modifiers::none());
        vcx.run_until_parked();
        assert!(e.read_with(&vcx, |e, _| e.open_menu.is_none()));
        assert!(!vcx.update(|window, _| focus.is_focused(window)));
    }

    /// Control-click is macOS's other right click.
    #[cfg(target_os = "macos")]
    #[gpui_kit::test]
    fn a_control_click_opens_the_menu(cx: &mut TestAppContext) {
        let mut t = editor(cx, "first line\n", ViewMode::Live);
        let p = at(&mut t, 0, 20.);
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::none()
        };
        t.1.simulate_click(p, ctrl);
        t.1.run_until_parked();
        assert!(is_open(&mut t));
    }

    /// Shift+F10 opens it at the caret, and keeps the selection.
    #[gpui_kit::test]
    fn the_keyboard_opens_the_menu_at_the_caret(cx: &mut TestAppContext) {
        let mut t = editor(cx, "first line\n", ViewMode::Live);
        t.0.update(&mut t.1, |e, _, _| e.select_range(0..5))
            .unwrap();
        draw(t.0, &mut t.1);
        t.1.simulate_keystrokes("shift-f10");
        t.1.run_until_parked();
        assert!(is_open(&mut t));
        assert_eq!(sel(&mut t), (0, 5));
        t.1.simulate_keystrokes("down down enter");
        t.1.run_until_parked();
        let copied = t.1.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(copied.as_deref(), Some("first"));
        t.1.dispatch_action(ShowContextMenu);
        assert!(is_open(&mut t));
    }

    /// A link's items name where it goes, only with the pointer on it.
    #[gpui_kit::test]
    fn a_link_can_be_opened_and_copied(cx: &mut TestAppContext) {
        let text = "[docs](https://example.com/a) and more\n\nlast\n";
        let mut t = editor(cx, text, ViewMode::Live);
        // The caret away from it, so the link's text alone shows.
        t.0.update(&mut t.1, |e, _, _| e.select_range(text.len()..text.len()))
            .unwrap();
        draw(t.0, &mut t.1);
        let p = at(&mut t, 0, 8.);
        right_click(&mut t, p);
        t.1.simulate_keystrokes("down down enter");
        t.1.run_until_parked();
        let copied = t.1.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(copied.as_deref(), Some("https://example.com/a"));
        assert_eq!(
            labels(&mut t, Some("u")).get(..3).unwrap(),
            ["Open u", "Copy u", "-"]
        );
    }

    /// A table cell has its rows' and columns' commands, which run there;
    /// the header row cannot be deleted.
    #[gpui_kit::test]
    fn a_table_cell_has_table_commands(cx: &mut TestAppContext) {
        let mut t = editor(cx, "| a | b |\n| --- | --- |\n| 1 | 2 |\n", ViewMode::Live);
        let p = at(&mut t, 2, 12.);
        right_click(&mut t, p);
        let mut want = CLIPBOARD.map(String::from).to_vec();
        want.extend(
            [
                "-",
                "Insert Row Above",
                "Insert Row Below",
                "Delete Row",
                "-",
                "Insert Column Left",
                "Insert Column Right",
                "Delete Column",
            ]
            .map(String::from),
        );
        assert_eq!(labels(&mut t, None), want);
        // From the end: Insert Column Right, Insert Column Left, Delete Row.
        t.1.simulate_keystrokes("up up up up enter");
        t.1.run_until_parked();
        let text = t.0.update(&mut t.1, |e, _, _| e.buffer.text()).unwrap();
        assert!(!text.contains('1'), "{text}");
        let p = at(&mut t, 0, 12.);
        right_click(&mut t, p);
        assert!(labels(&mut t, None).contains(&"(Delete Row)".into()));
    }

    /// Nothing that edits is on in Reading Mode; a code block can still be
    /// copied, and the table's commands are not there.
    #[gpui_kit::test]
    fn reading_mode_only_copies(cx: &mut TestAppContext) {
        let text = "```rust\nlet a = 1;\n```\n\n| a |\n| --- |\n| 1 |\n";
        let mut t = editor(cx, text, ViewMode::Reading);
        let p = at(&mut t, 1, 12.);
        right_click(&mut t, p);
        assert_eq!(
            labels(&mut t, None),
            [
                "(Cut)",
                "(Copy)",
                "(Paste)",
                "(Paste as Plain Text)",
                "Select All",
                "-",
                "Copy Code Block",
                "Wrap Code Block"
            ]
        );
        let cell = text.find("| 1").unwrap() + 2;
        t.0.update(&mut t.1, |e, _, _| e.select_range(cell..cell))
            .unwrap();
        assert_eq!(labels(&mut t, None).len(), 5);
    }
}
