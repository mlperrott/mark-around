//! The Insert tab's pickers: a code block's language, a Diagram and a
//! table's size.

use super::*;

/// The Insert tab's grid picker: the largest table it offers.
const PICKER_ROWS: usize = 8;
const PICKER_COLS: usize = 10;

impl Ribbon {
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

    /// The Insert tab's code block button: a list of languages, and a
    /// field for any other, each inserting a fenced block (around the
    /// selected lines, if any).
    pub(super) fn language_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
            .map(|b| with_caret(b, self.enabled))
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
    pub(super) fn diagram_picker(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let b = Button::new("insert-diagram").ghost();
        let b = if self.display == DisplayMode::Classic {
            self.face(b, assets::IconName::Workflow, "Diagram")
        } else {
            // As the code block button: room for the caret.
            b.child(Icon::new(assets::IconName::Workflow))
        };
        let trigger = b
            .map(|b| with_caret(b, self.enabled))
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

    /// The Insert tab's table grid picker: hover to choose a size, click
    /// to insert that table at the caret.
    pub(super) fn grid_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let me = cx.entity().downgrade();
        let b = Button::new("insert-table").ghost();
        let b = if self.display == DisplayMode::Classic {
            self.face(b, assets::IconName::Table, "Table")
        } else {
            b.icon(Icon::new(assets::IconName::Table)).label("Table")
        };
        let trigger = b
            .map(|b| with_caret(b, self.enabled))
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
