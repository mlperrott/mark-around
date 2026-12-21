//! The keys of the Ribbon's Actions, and what handles them.

use super::*;

/// The table the Insert Table shortcut makes: rows (with the header) and
/// columns.
const DEFAULT_TABLE: (usize, usize) = (3, 3);

pub(crate) fn bind_keys(cx: &mut App) {
    // Cmd on macOS, Ctrl elsewhere (as in `workspace::bind_keys`).
    let mac = cfg!(target_os = "macos");
    let k = |m: &'static str, o: &'static str| if mac { m } else { o };
    let ctx = Some("Editor");
    cx.bind_keys([
        KeyBinding::new(k("cmd-b", "ctrl-b"), Bold, ctx),
        KeyBinding::new(k("cmd-i", "ctrl-i"), Italic, ctx),
        KeyBinding::new(k("cmd-shift-x", "ctrl-shift-x"), Strikethrough, ctx),
        // Cmd/Ctrl+E is Source Mode. Ctrl on macOS too: Cmd+` is the
        // system's, to switch windows (#135).
        KeyBinding::new("ctrl-`", InlineCode, ctx),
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

/// Bind the KeyTips shortcut the settings name now.
pub(crate) fn rebind_keytips(cx: &mut App) {
    let binding = keytips_binding(cx);
    cx.bind_keys([binding]);
}

/// The settings file's key for the KeyTips shortcut.
const KEYTIPS_SETTING: &str = "keytips_shortcut";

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
/// Appearance and KeyTips) on the Workspace's element. `modal`: whether the
/// Quick Switcher or Command Palette has the keyboard, so KeyTips must not
/// take it.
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

/// Register the Ribbon's editing and View Mode Actions on the Editor's element.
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
    fn alert<A: Action, E: InteractiveElement>(el: E, cx: &mut Context<Editor>, kind: Alert) -> E {
        el.on_action(cx.listener(move |e, _: &A, _, cx| {
            e.run_alert(kind);
            cx.notify();
        }))
    }
    let el = alert::<AlertNote, _>(el, cx, Alert::Note);
    let el = alert::<AlertTip, _>(el, cx, Alert::Tip);
    let el = alert::<AlertImportant, _>(el, cx, Alert::Important);
    let el = alert::<AlertWarning, _>(el, cx, Alert::Warning);
    let el = alert::<AlertCaution, _>(el, cx, Alert::Caution);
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
