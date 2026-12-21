//! Tests of the Ribbon's commands and state.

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
    let doc = "- some **bold** text\n".repeat(super::format::LARGE_BLOCK / 20);
    let w = editor(cx, &doc);
    w.update(cx, |e, _, _| {
        e.set_view_mode(ViewMode::Source);
        for p in [0, doc.len() / 2, doc.len() - 1] {
            let line = e.buffer.line_start(e.buffer.line_of(p));
            let flags = e.format_flags_at(line + 9..line + 9);
            assert_eq!(flags, F::BOLD | F::BULLETED_LIST);
            let (_, read) = e.view.format_cache.block.as_ref().unwrap();
            assert!(read.range().len() <= 21 * (2 * super::format::NEAR_LINES + 1));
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

/// Issue #155: in a code block or Front Matter the inline commands do
/// nothing, so their buttons are off, as block commands are in a cell.
#[gpui_kit::test]
fn inline_buttons_are_off_in_code_and_front_matter(cx: &mut TestAppContext) {
    let text = "---\ntitle: a\n---\n\nword\n\n```\ncode\n```\n";
    let w = editor(cx, text);
    let e = w.root(cx).unwrap();
    let ribbon = cx.new(|_| Ribbon::new());
    for (at, on) in [("title", false), ("word", true), ("code", false)] {
        let at = text.find(at).unwrap();
        e.update(cx, |e, _| e.move_to(at, false, false));
        ribbon.update(cx, |r, cx| {
            r.refresh(Some(&e), cx);
            let commands = r.commands(false);
            for label in ["Bold", "Italic", "Strikethrough", "Inline Code"] {
                let c = commands.iter().find(|c| c.label == label).unwrap();
                assert_eq!(c.enabled, on, "{label} at {at}");
            }
        });
    }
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
        .chain(super::HEADING_LEVELS.map(|l| (super::heading_label(l), super::heading_action(l))))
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
        let binding = vcx.update(|window, _| window.bindings_for_action_in(&*action, &focus).pop());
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

/// Issue #134: Cmd/Ctrl+B, a word, Cmd/Ctrl+B again took the bold away.
/// It ends it, in both View Modes that edit and in a table cell.
#[gpui_kit::test]
fn the_same_key_starts_and_ends_bold_as_you_type(cx: &mut TestAppContext) {
    let m = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    for (text, at, want) in [
        ("", 0, "**word** plain"),
        (
            "| a |\n|---|\n|  |\n",
            14,
            "| a |\n|---|\n| **word** plain |\n",
        ),
    ] {
        for mode in [ViewMode::Live, ViewMode::Source] {
            let d = tempfile::tempdir().unwrap();
            let path = d.path().join("a.md");
            std::fs::write(&path, text).unwrap();
            crate::ribbon::init_for_tests(cx);
            cx.update(crate::bind_all_keys);
            let (ws, mut cx) = crate::test_support::open_workspace(cx, None, vec![path]);
            let e = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
            let focus = e.read_with(&cx, |e, _| e.view.focus.clone());
            cx.update(|window, cx| window.focus(&focus, cx));
            e.update(&mut cx, |e, _| {
                e.set_view_mode(mode);
                e.move_to(at, false, false);
            });
            cx.run_until_parked();
            cx.simulate_keystrokes(&format!("{m}-b"));
            cx.simulate_input("word");
            cx.simulate_keystrokes(&format!("{m}-b"));
            cx.simulate_input(" plain");
            let squeezed = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
            e.read_with(&cx, |e, _| {
                assert_eq!(squeezed(&e.buffer.text()), squeezed(want), "{mode:?}")
            });
            // Leaving it is no edit: one Undo takes back what came after.
            cx.simulate_keystrokes(&format!("{m}-z"));
            e.read_with(&cx, |e, _| assert!(e.buffer.text().contains("**word**")));
        }
    }
}
