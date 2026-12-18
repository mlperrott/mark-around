//! The Document's core commands as GPUI Actions: Save, Save As, Undo,
//! Redo, Cut, Copy and Select All (Paste and Paste as Plain Text are in
//! `paste.rs`). Each is bound to its usual shortcut, Cmd on macOS and Ctrl
//! elsewhere: Save and Save As in the Workspace's context, so they work
//! from anywhere in the window (the Find Bar, the Outline, the file tree),
//! the rest in the Editor's. The Command Palette lists
//! it with its shortcut and the menus (`app_menu.rs`, the Ribbon's File
//! menu) run the same command as the key. They act on the View they were
//! dispatched to, as a keystroke does.
//!
//! They live in a module of their own: an Action named `Copy` would hide
//! the `Copy` trait in any module that declared it.

use crate::Editor;
use gpui_kit::*;

actions!(
    markaround,
    [
        Save,
        SaveAs,
        Undo,
        Redo,
        Cut,
        Copy,
        SelectAll,
        CopyCodeBlock,
        WrapCodeBlock,
        CopyDiagramPng,
        CopyDiagramSvg,
        OpenDiagram
    ]
);

/// How long a code block's copy button says "Copied".
pub(crate) const COPIED_FOR: std::time::Duration = std::time::Duration::from_millis(1500);

/// The bindings: Cmd on macOS, Ctrl elsewhere. Redo is also Cmd/Ctrl+Y.
///
/// Save and Save As are the Workspace's: the Editor is inside it, so with
/// the Document focused its own handler takes them first (and does not
/// propagate), and elsewhere `Workspace::save_active` does. Undo, Cut,
/// Copy and Select All stay the Editor's: a text field (the Find Bar's)
/// has its own.
pub(crate) fn bind_keys(cx: &mut App) {
    let k = |m: &'static str, o: &'static str| if cfg!(target_os = "macos") { m } else { o };
    let ctx = Some("Editor");
    let window = Some("Workspace");
    cx.bind_keys([
        KeyBinding::new(k("cmd-s", "ctrl-s"), Save, window),
        KeyBinding::new(k("cmd-shift-s", "ctrl-shift-s"), SaveAs, window),
        KeyBinding::new(k("cmd-z", "ctrl-z"), Undo, ctx),
        KeyBinding::new(k("cmd-shift-z", "ctrl-shift-z"), Redo, ctx),
        KeyBinding::new(k("cmd-y", "ctrl-y"), Redo, ctx),
        KeyBinding::new(k("cmd-x", "ctrl-x"), Cut, ctx),
        KeyBinding::new(k("cmd-c", "ctrl-c"), Copy, ctx),
        KeyBinding::new(k("cmd-a", "ctrl-a"), SelectAll, ctx),
    ]);
}

/// Register the commands on the element of View `view`: each first makes
/// that View the resident one (it has the keyboard).
pub(crate) fn on_actions<E: InteractiveElement>(
    el: E,
    view: crate::views::ViewId,
    cx: &mut Context<Editor>,
) -> E {
    fn on<A: Action, E: InteractiveElement>(
        el: E,
        view: crate::views::ViewId,
        cx: &mut Context<Editor>,
        run: fn(&mut Editor, &mut Window, &mut Context<Editor>),
    ) -> E {
        el.on_action(cx.listener(move |e, _: &A, window, cx| {
            if e.make_resident(view) {
                run(e, window, cx);
                cx.notify();
            }
        }))
    }
    let el = on::<Save, _>(el, view, cx, |e, window, cx| e.save_or_ask(window, cx));
    let el = on::<SaveAs, _>(el, view, cx, |e, window, cx| e.save_as(false, window, cx));
    let el = on::<Undo, _>(el, view, cx, |e, _, _| e.undo());
    let el = on::<Redo, _>(el, view, cx, |e, _, _| e.redo());
    let el = on::<Cut, _>(el, view, cx, |e, _, cx| e.cut(cx));
    let el = on::<Copy, _>(el, view, cx, |e, _, cx| e.copy(cx));
    let el = on::<CopyCodeBlock, _>(el, view, cx, |e, _, cx| {
        e.copy_code_block(e.view.caret, cx);
    });
    let el = on::<WrapCodeBlock, _>(el, view, cx, |e, _, _| {
        e.toggle_code_wrap(e.view.caret);
    });
    let el = on::<CopyDiagramPng, _>(el, view, cx, |e, _, cx| {
        e.copy_diagram(e.view.caret, crate::diagrams::CopyAs::Png, cx);
    });
    let el = on::<CopyDiagramSvg, _>(el, view, cx, |e, _, cx| {
        e.copy_diagram(e.view.caret, crate::diagrams::CopyAs::Svg, cx);
    });
    let el = on::<OpenDiagram, _>(el, view, cx, |e, window, cx| {
        e.open_diagram(e.view.caret, window, cx);
    });
    on::<SelectAll, _>(el, view, cx, |e, _, _| e.select_all())
}

impl Editor {
    /// Copy the selection's text to the clipboard; nothing without one.
    pub(crate) fn copy(&mut self, cx: &mut App) {
        if !self.sel().is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.selected_text()));
        }
    }

    /// Copy the selection, then delete it as one undo step. Nothing in a
    /// locked Document.
    pub(crate) fn cut(&mut self, cx: &mut App) {
        if !self.sel().is_empty() && !self.locked() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.selected_text()));
            self.insert("", true);
            // Its own undo step, which typing after it does not join.
            self.buffer.commit_group();
        }
    }

    /// Copy the code of the fenced block holding `at`, without its fences,
    /// as the file has it. The caret and the Document are left alone.
    /// False, copying nothing, outside a fenced block.
    pub(crate) fn copy_code_block(&mut self, at: usize, cx: &mut Context<Self>) -> bool {
        let Some(f) = self.fenced_code_at(at) else {
            return false;
        };
        let Some(code) = self.fenced_code_text(&f) else {
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(code));
        self.say_copied(f.range.start, "Code copied", cx);
        true
    }

    /// The fenced block starting at `block` was copied: its copy button says
    /// so for a moment, and `said` is announced.
    pub(crate) fn say_copied(&mut self, block: usize, said: &str, cx: &mut Context<Self>) {
        // Replacing the timer of an earlier copy drops it: only this one
        // clears the label.
        let timer = cx.spawn(async move |e, cx| {
            cx.background_executor().timer(COPIED_FOR).await;
            e.update(cx, |e, cx| {
                e.code_copied = None;
                cx.notify();
            })
            .ok();
        });
        self.code_copied = Some((block, timer));
        self.view.a11y_notice = Some((self.view.caret, said.to_string()));
    }

    /// The caret is in a fenced code block, for Copy Code Block.
    pub(crate) fn caret_in_fenced_code(&mut self) -> bool {
        self.fenced_code_at(self.view.caret).is_some()
    }

    /// Select the whole Document, as any other selection is made: the
    /// typing run, a cell selection and a grip drag end.
    pub(crate) fn select_all(&mut self) {
        self.select_range(0..self.buffer.len_bytes());
    }
}

/// The Edit menu's Actions (Undo, Redo, Cut, Copy, Paste, Paste as Plain
/// Text, Select All) inside `el`, a container of gpui-kit text fields (a
/// dialog's, the palette's query): each is passed on as the text field's
/// own Action, to the focused field. Only the Editor handles ours, so
/// without this macOS would grey the Edit menu out in every text field.
pub(crate) fn forward_to_text_fields<E: InteractiveElement>(el: E) -> E {
    use gpui_kit::component::input as field;
    fn fwd<A: Action, E: InteractiveElement>(el: E, to: fn() -> Box<dyn Action>) -> E {
        el.on_action(move |_: &A, window, cx| window.dispatch_action(to(), cx))
    }
    let el = fwd::<Undo, _>(el, || Box::new(field::Undo));
    let el = fwd::<Redo, _>(el, || Box::new(field::Redo));
    let el = fwd::<Cut, _>(el, || Box::new(field::Cut));
    let el = fwd::<Copy, _>(el, || Box::new(field::Copy));
    let el = fwd::<crate::Paste, _>(el, || Box::new(field::Paste));
    let el = fwd::<crate::PasteAsPlainText, _>(el, || Box::new(field::Paste));
    fwd::<SelectAll, _>(el, || Box::new(field::SelectAll))
}

/// The commands as the Command Palette and the menus name them: (label,
/// Action).
pub(crate) fn edit_commands() -> [(&'static str, Box<dyn Action>); 12] {
    [
        ("Undo", Box::new(Undo)),
        ("Redo", Box::new(Redo)),
        ("Cut", Box::new(Cut)),
        ("Copy", Box::new(Copy)),
        ("Copy Code Block", Box::new(CopyCodeBlock)),
        ("Wrap Code Block", Box::new(WrapCodeBlock)),
        ("Copy Diagram as PNG", Box::new(CopyDiagramPng)),
        ("Copy Diagram as SVG", Box::new(CopyDiagramSvg)),
        ("Open Diagram", Box::new(OpenDiagram)),
        ("Paste", Box::new(crate::Paste)),
        ("Paste as Plain Text", Box::new(crate::PasteAsPlainText)),
        ("Select All", Box::new(SelectAll)),
    ]
}

#[cfg(test)]
mod tests {
    use crate::workspace::Workspace;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    const M: &str = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    fn window(
        cx: &mut TestAppContext,
        path: std::path::PathBuf,
    ) -> (Entity<Workspace>, VisualTestContext) {
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        crate::test_support::open_workspace(cx, None, vec![path])
    }

    /// Each Action does what its key did: the key and the Action dispatched
    /// directly (as a menu or the palette does) give the same result.
    #[gpui_kit::test]
    fn each_action_does_what_its_key_did(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.md");
        std::fs::write(&p, "one two\r\n").unwrap();
        let (ws, mut cx) = window(cx, p.clone());
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        let focus = e.read_with(&cx, |e, _| e.view.focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        let text = |cx: &mut VisualTestContext| e.read_with(cx, |e, _| e.buffer.text());
        let run = |cx: &mut VisualTestContext, a: Box<dyn gpui_kit::Action>| {
            let f = focus.clone();
            cx.update(|window, cx| f.dispatch_action(&*a, window, cx));
            cx.run_until_parked();
        };
        // Select All, by key and by Action.
        cx.simulate_keystrokes(&format!("{M}-a"));
        assert_eq!(
            e.read_with(&cx, |e, _| (e.view.anchor, e.view.caret)),
            (0, 9)
        );
        e.update(&mut cx, |e, _| e.move_to(0, false, false));
        run(&mut cx, Box::new(super::SelectAll));
        assert_eq!(
            e.read_with(&cx, |e, _| (e.view.anchor, e.view.caret)),
            (0, 9)
        );
        // Copy, by key and by Action.
        e.update(&mut cx, |e, _| e.select_range(0..3));
        cx.simulate_keystrokes(&format!("{M}-c"));
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("one")
        );
        e.update(&mut cx, |e, _| e.select_range(4..7));
        run(&mut cx, Box::new(super::Copy));
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("two")
        );
        // Cut by key, then Undo by Action and Redo by key: one undo step,
        // and back to clean once undone.
        e.update(&mut cx, |e, _| e.select_range(0..4));
        cx.simulate_keystrokes(&format!("{M}-x"));
        assert_eq!(text(&mut cx), "two\r\n");
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("one ")
        );
        run(&mut cx, Box::new(super::Undo));
        assert_eq!(text(&mut cx), "one two\r\n");
        assert!(!e.read_with(&cx, |e, _| e.buffer.is_dirty()));
        cx.simulate_keystrokes(&format!("{M}-shift-z"));
        assert_eq!(text(&mut cx), "two\r\n");
        cx.simulate_keystrokes(&format!("{M}-z"));
        assert_eq!(text(&mut cx), "one two\r\n");
        cx.simulate_keystrokes(&format!("{M}-y"));
        assert_eq!(text(&mut cx), "two\r\n");
        // Cut by Action, Redo by Action.
        e.update(&mut cx, |e, _| e.select_range(0..3));
        run(&mut cx, Box::new(super::Cut));
        assert_eq!(text(&mut cx), "\r\n");
        run(&mut cx, Box::new(super::Undo));
        run(&mut cx, Box::new(super::Redo));
        assert_eq!(text(&mut cx), "\r\n");
        // Save by Action writes exactly the buffer (CRLF kept), and the
        // Document is clean; Save by key the same after another edit.
        run(&mut cx, Box::new(super::Save));
        assert_eq!(std::fs::read(&p).unwrap(), b"\r\n");
        assert!(!e.read_with(&cx, |e, _| e.buffer.is_dirty()));
        run(&mut cx, Box::new(super::Undo));
        assert!(e.read_with(&cx, |e, _| e.buffer.is_dirty()));
        cx.simulate_keystrokes(&format!("{M}-s"));
        assert_eq!(std::fs::read(&p).unwrap(), b"two\r\n");
        assert!(!e.read_with(&cx, |e, _| e.buffer.is_dirty()));
    }

    /// Copy Code Block copies the code of the block holding the caret, and
    /// nothing elsewhere.
    #[gpui_kit::test]
    fn copy_code_block_copies_the_caret_s_block(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.md");
        let doc = "para\n\n> ```sh\n> ls\n> ```\n";
        std::fs::write(&p, doc).unwrap();
        let (ws, mut cx) = window(cx, p);
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        let focus = e.read_with(&cx, |e, _| e.view.focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        let run = |cx: &mut VisualTestContext| {
            let f = focus.clone();
            cx.update(|window, cx| f.dispatch_action(&super::CopyCodeBlock, window, cx));
            cx.run_until_parked();
        };
        let clip = |cx: &mut VisualTestContext| cx.read_from_clipboard().and_then(|c| c.text());
        e.update(&mut cx, |e, _| e.move_to(1, false, false));
        run(&mut cx);
        assert_eq!(clip(&mut cx), None, "not in a fenced block");
        e.update(&mut cx, |e, _| {
            e.move_to(doc.find("ls").unwrap(), false, false)
        });
        run(&mut cx);
        assert_eq!(clip(&mut cx).as_deref(), Some("ls\n"));
        assert_eq!(e.read_with(&cx, |e, _| e.buffer.text()), doc);
    }

    /// Cut, then typing at once: the Cut is an undo step of its own.
    #[gpui_kit::test]
    fn typing_after_a_cut_is_another_undo_step(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.md");
        std::fs::write(&p, "one two\n").unwrap();
        let (ws, mut cx) = window(cx, p);
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        let focus = e.read_with(&cx, |e, _| e.view.focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        e.update(&mut cx, |e, _| e.select_range(0..4));
        cx.simulate_keystrokes(&format!("{M}-x"));
        cx.simulate_input("x");
        assert_eq!(e.read_with(&cx, |e, _| e.buffer.text()), "xtwo\n");
        cx.simulate_keystrokes(&format!("{M}-z"));
        assert_eq!(e.read_with(&cx, |e, _| e.buffer.text()), "two\n");
    }

    /// Select All is a selection like any other: it ends a cell selection
    /// and the typing run, so typing over it is an undo step of its own.
    #[gpui_kit::test]
    fn select_all_ends_the_cell_selection_and_the_typing_run(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.md");
        std::fs::write(&p, "| a | b |\n|---|---|\n| c | d |\n\nab").unwrap();
        let (ws, mut cx) = window(cx, p);
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        let focus = e.read_with(&cx, |e, _| e.view.focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        let end = e.update(&mut cx, |e, _| {
            let end = e.buffer.len_bytes();
            e.move_to(end, false, false);
            end
        });
        cx.simulate_input("cd");
        e.update(&mut cx, |e, _| {
            e.view.cell_sel = Some(crate::structure::CellSel {
                span_start: 0,
                lines_start: 0,
                anchor: (0, 0),
                head: (1, 1),
            })
        });
        cx.simulate_keystrokes(&format!("{M}-a"));
        e.read_with(&cx, |e, _| {
            assert_eq!((e.view.anchor, e.view.caret), (0, end + 2));
            assert!(e.view.cell_sel.is_none());
        });
        cx.simulate_input("x");
        assert_eq!(e.read_with(&cx, |e, _| e.buffer.text()), "x");
        cx.simulate_keystrokes(&format!("{M}-z"));
        assert!(e.read_with(&cx, |e, _| e.buffer.text()).ends_with("\nabcd"));
    }

    /// The Edit menu's Actions reach a gpui-kit text field: macOS enables
    /// its items there, and they edit the field (the Command Palette's
    /// query, a dialog's fields).
    #[gpui_kit::test]
    fn the_edit_actions_work_in_text_fields(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.md");
        std::fs::write(&p, "word\n").unwrap();
        let (ws, mut cx) = window(cx, p);
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        let focus = e.read_with(&cx, |e, _| e.view.focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        let ours = || -> [Box<dyn gpui_kit::Action>; 7] {
            [
                Box::new(super::Undo),
                Box::new(super::Redo),
                Box::new(super::Cut),
                Box::new(super::Copy),
                Box::new(crate::Paste),
                Box::new(crate::PasteAsPlainText),
                Box::new(super::SelectAll),
            ]
        };
        let available = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                ours()
                    .iter()
                    .all(|a| window.is_action_available(a.as_ref(), cx))
            })
        };
        let run = |cx: &mut VisualTestContext, a: Box<dyn gpui_kit::Action>| {
            cx.update(|window, cx| window.dispatch_action(a, cx));
            cx.run_until_parked();
        };
        let copied = |cx: &mut VisualTestContext| {
            cx.read_from_clipboard()
                .and_then(|c| c.text())
                .unwrap_or_default()
        };
        // The Command Palette's query.
        run(&mut cx, Box::new(crate::overlay::CommandPalette));
        assert!(!cx.update(|window, _| focus.is_focused(window)));
        assert!(available(&mut cx), "the Edit menu in the palette");
        cx.simulate_input("bol");
        run(&mut cx, Box::new(super::SelectAll));
        run(&mut cx, Box::new(super::Copy));
        assert_eq!(copied(&mut cx), "bol");
        run(&mut cx, Box::new(super::Cut));
        run(&mut cx, Box::new(crate::Paste));
        run(&mut cx, Box::new(crate::Paste));
        run(&mut cx, Box::new(super::SelectAll));
        run(&mut cx, Box::new(super::Copy));
        assert_eq!(copied(&mut cx), "bolbol");
        assert_eq!(e.read_with(&cx, |e, _| e.buffer.text()), "word\n");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        // A dialog's fields: Insert Link.
        cx.update(|window, cx| window.focus(&focus, cx));
        run(&mut cx, Box::new(crate::ribbon::InsertLink));
        assert!(cx.update(|window, cx| {
            use gpui_kit::component::WindowExt as _;
            window.has_active_dialog(cx)
        }));
        assert!(available(&mut cx), "the Edit menu in a dialog");
        cx.simulate_input("http://x");
        run(&mut cx, Box::new(super::SelectAll));
        run(&mut cx, Box::new(super::Copy));
        assert_eq!(copied(&mut cx), "http://x");
    }

    /// Reading Mode refuses Cut, as it refuses typing; Copy, Select All,
    /// and Undo and Redo (of an Agent Edit that landed there) still work.
    #[gpui_kit::test]
    fn a_locked_document_copies_but_does_not_cut(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.md");
        std::fs::write(&p, "text\n").unwrap();
        let (ws, mut cx) = window(cx, p);
        let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        let focus = e.read_with(&cx, |e, _| e.view.focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        e.update(&mut cx, |e, _| {
            e.set_view_mode(crate::live::ViewMode::Reading);
        });
        cx.simulate_keystrokes(&format!("{M}-a {M}-x"));
        assert_eq!(e.read_with(&cx, |e, _| e.buffer.text()), "text\n");
        cx.simulate_keystrokes(&format!("{M}-c"));
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("text\n")
        );
        e.update(&mut cx, |e, cx| {
            let r = markaround_text::agent::Replacement {
                old: "text".into(),
                new: "agent".into(),
                all: false,
            };
            e.apply_agent_edit(&[r], cx).unwrap();
        });
        cx.simulate_keystrokes(&format!("{M}-z"));
        assert_eq!(e.read_with(&cx, |e, _| e.buffer.text()), "text\n");
        cx.simulate_keystrokes(&format!("{M}-shift-z"));
        assert_eq!(e.read_with(&cx, |e, _| e.buffer.text()), "agent\n");
    }
}
