//! The Outline panel itself: the window's state, its rows and its keys
//! (see `crate::outline`).

use super::Workspace;
use crate::outline::{OutlineView, Row};
use crate::tab_order::TabSection as _;
use crate::views::ViewId;
use crate::Editor;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The settings file's key for whether new windows show the Outline.
pub(crate) const SETTING: &str = "outline_panel";
const ROW_H: f32 = 22.0;
const WIDTH: f32 = 240.0;
/// Indent per tree depth.
const INDENT: f32 = 14.0;

/// The window's Outline panel.
pub(crate) struct OutlinePanel {
    pub shown: bool,
    pub focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// The keyboard's row, by heading id.
    cursor: Option<u64>,
    /// Its index when last seen, to find it again without a search.
    cursor_row: usize,
    /// The Document, view and current heading last scrolled to.
    followed: Option<(EntityId, ViewId, Option<u64>)>,
    /// The Editor whose block index is kept for the panel.
    pub(crate) editor: Option<WeakEntity<Editor>>,
}

impl OutlinePanel {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self {
            shown: crate::settings::get(cx, SETTING).as_deref() == Some("shown"),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            cursor: None,
            cursor_row: 0,
            followed: None,
            editor: None,
        }
    }
}

impl Workspace {
    /// Show or hide the Outline. Shown with a Document, it takes the
    /// keyboard; hidden, the keyboard goes back to the Editor if the panel
    /// had it. The choice is the default for new windows.
    pub(crate) fn toggle_outline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An overlay left open would keep its focus trap with the
        // keyboard elsewhere.
        self.close_overlay(window, cx);
        let has_doc = self.active_editor().is_some();
        let p = &mut self.outline;
        p.shown = !p.shown;
        if p.shown {
            p.cursor = None;
            // Without a Document there is no panel to take it.
            if has_doc {
                p.focus.focus(window, cx);
            }
        } else {
            if p.focus.contains_focused(window, cx) {
                self.focus_editor(window, cx);
            }
            self.follow_outline(None, cx);
        }
        let shown = self.outline.shown;
        self.update_ribbon(cx, move |r, cx| r.set_outline(shown, cx));
        crate::settings::set(cx, SETTING, if shown { "shown" } else { "hidden" });
        cx.notify();
    }

    /// Keep the block index for `editor` only: the one the panel shows.
    pub(crate) fn follow_outline(&mut self, editor: Option<&Entity<Editor>>, cx: &mut App) {
        let was = self.outline.editor.as_ref().and_then(WeakEntity::upgrade);
        if was.as_ref().map(Entity::entity_id) == editor.map(Entity::entity_id) {
            return;
        }
        if let Some(e) = was {
            e.update(cx, |e, _| e.drop_outline_index());
        }
        self.outline.editor = editor.map(Entity::downgrade);
    }

    /// What the panel shows: the focused pane's active Document, and that
    /// pane's view of it, whose caret it follows and moves. The other
    /// pane may show the same Document; its view is left alone.
    fn outline_target(&self) -> Option<(Entity<Editor>, ViewId)> {
        self.tabs
            .get(self.active)
            .map(|t| (t.editor.clone(), t.view))
    }

    /// The rows of the Document the panel shows, and its view's caret's
    /// row.
    fn outline_rows(&self, cx: &mut App) -> Option<OutlineView> {
        let (e, view) = self.outline_target()?;
        e.update(cx, |e, _| e.with_view(view, Editor::outline_view))
    }

    /// The keyboard back to the focused pane's view.
    pub(super) fn focus_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            self.focus.focus(window, cx);
        } else {
            self.activate(self.active, window, cx);
        }
    }

    /// Go to heading `id` in the focused pane's view; `keep` leaves the
    /// keyboard in the panel.
    fn outline_go(&mut self, id: u64, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((e, view)) = self.outline_target() else {
            return;
        };
        self.outline.cursor = Some(id);
        e.update(cx, |e, cx| {
            if e.with_view(view, |e| e.go_to_heading(id)) == Some(true) {
                cx.notify();
            }
        });
        if !keep {
            self.focus_editor(window, cx);
        }
        cx.notify();
    }

    fn outline_toggle_row(&mut self, id: u64, expand: Option<bool>, cx: &mut Context<Self>) {
        if let Some(e) = self.active_editor().cloned() {
            if e.update(cx, |e, _| e.set_outline_expanded(id, expand)) {
                cx.notify();
            }
        }
    }

    /// A key pressed while the panel has the keyboard.
    fn outline_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = ev.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.shift {
            return;
        }
        let Some(view) = self.outline_rows(cx) else {
            return;
        };
        let rows = &view.rows;
        if rows.is_empty() {
            if ev.keystroke.key == "escape" {
                self.focus_editor(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        let at = self
            .outline
            .cursor
            .and_then(|id| row_of(rows, id, self.outline.cursor_row))
            .or(view.current)
            .unwrap_or(0);
        let row = &rows[at];
        let mut to = at;
        match ev.keystroke.key.as_str() {
            "up" => to = at.saturating_sub(1),
            "down" => to = (at + 1).min(rows.len() - 1),
            "home" => to = 0,
            "end" => to = rows.len() - 1,
            "left" => {
                if row.has_children && row.expanded {
                    self.outline_toggle_row(row.id, Some(false), cx);
                } else if let Some(p) = rows[..at].iter().rposition(|r| r.depth < row.depth) {
                    to = p;
                }
            }
            "right" => {
                if row.has_children && !row.expanded {
                    self.outline_toggle_row(row.id, Some(true), cx);
                } else if row.has_children {
                    to = at + 1;
                }
            }
            "enter" => {
                self.outline_go(row.id, false, window, cx);
                cx.stop_propagation();
                return;
            }
            "space" => {
                self.outline_go(row.id, true, window, cx);
                cx.stop_propagation();
                return;
            }
            "escape" => {
                self.focus_editor(window, cx);
                cx.stop_propagation();
                return;
            }
            _ => return,
        }
        self.outline.cursor = rows.get(to).map(|r| r.id);
        self.outline.cursor_row = to;
        self.outline
            .scroll
            .scroll_to_item(to, ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }

    /// The Outline panel, while it is shown and a Document is open.
    pub(crate) fn outline_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let target = self.outline_target().filter(|_| self.outline.shown);
        self.follow_outline(target.as_ref().map(|t| &t.0), cx);
        let (editor, view_id) = target?;
        let view = self.outline_rows(cx)?;
        let focused = self.outline.focus.contains_focused(window, cx);
        let rows = view.rows.clone();
        // Follow the caret: scroll its heading into view when it, or the
        // view the panel follows, changes.
        let current_id = view.current.and_then(|i| rows.get(i)).map(|r| r.id);
        let followed = Some((editor.entity_id(), view_id, current_id));
        if self.outline.followed != followed {
            self.outline.followed = followed;
            if let Some(i) = view.current {
                self.outline
                    .scroll
                    .scroll_to_item(i, ScrollStrategy::Nearest);
            }
            if !focused {
                self.outline.cursor = current_id;
                self.outline.cursor_row = view.current.unwrap_or(0);
            }
        }
        // The keyboard's row: kept while it is shown, else the caret's,
        // else the first.
        let cursor_row = self
            .outline
            .cursor
            .and_then(|id| row_of(&rows, id, self.outline.cursor_row))
            .or(view.current)
            .or((!rows.is_empty()).then_some(0));
        self.outline.cursor = cursor_row.and_then(|i| rows.get(i)).map(|r| r.id);
        self.outline.cursor_row = cursor_row.unwrap_or(0);
        let cursor = self.outline.cursor;
        let current = view.current;
        let ws = cx.entity().downgrade();
        let list = uniform_list("outline", rows.len(), move |range, _, _| {
            range
                .filter_map(|ix| {
                    let row = rows.get(ix)?.clone();
                    let is_cursor = cursor == Some(row.id);
                    let title: SharedString = if row.title.is_empty() {
                        "(empty heading)".into()
                    } else {
                        row.title.clone()
                    };
                    let marker = match (row.has_children, row.expanded) {
                        (true, true) => "▾",
                        (true, false) => "▸",
                        _ => "",
                    };
                    let (go, fold) = (ws.clone(), ws.clone());
                    let id = row.id;
                    let selector = format!("outline-row-{title}");
                    Some(
                        div()
                            .id(("outline-row", row.id as usize))
                            .debug_selector(move || selector)
                            .role(Role::TreeItem)
                            .aria_label(title.clone())
                            .aria_description(format!("Heading level {}", row.level))
                            .aria_level(row.depth + 1)
                            .aria_selected(is_cursor)
                            .when(row.has_children, |d| d.aria_expanded(row.expanded))
                            .when(is_cursor, |d| d.aria_active_descendant())
                            .h(px(ROW_H))
                            .flex()
                            .items_center()
                            .gap_1()
                            .pl(px(8. + INDENT * row.depth as f32))
                            .pr_2()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .cursor_pointer()
                            .when(current == Some(ix), |d| {
                                d.bg(crate::appearance::current().selected_bg)
                            })
                            .when(is_cursor && focused, |d| {
                                d.border_1()
                                    .border_color(crate::appearance::current().accent)
                            })
                            .when(row.depth == 0, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(
                                div()
                                    .id(("outline-fold", row.id as usize))
                                    .w(px(12.))
                                    .flex_shrink_0()
                                    .child(marker)
                                    .when(row.has_children, |d| {
                                        d.on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            let _ = fold.update(cx, |ws, cx| {
                                                ws.outline_toggle_row(id, None, cx)
                                            });
                                        })
                                    }),
                            )
                            .child(div().overflow_hidden().text_ellipsis().child(title))
                            .on_click(move |_, window, cx| {
                                let _ =
                                    go.update(cx, |ws, cx| ws.outline_go(id, false, window, cx));
                            }),
                    )
                })
                .collect()
        })
        .track_scroll(&self.outline.scroll)
        .flex_1();
        let empty = view.rows.is_empty();
        Some(
            div()
                .debug_selector(|| "outline-panel".into())
                .w(px(WIDTH))
                .flex_shrink_0()
                .tab_section(crate::tab_order::OUTLINE)
                .flex()
                .flex_col()
                .border_l_1()
                .border_color(crate::appearance::current().border)
                .bg(crate::appearance::current().surface)
                .text_size(px(13.0))
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Outline"),
                )
                .child(
                    div()
                        .id("outline-tree")
                        .role(Role::Tree)
                        .aria_label("Outline")
                        .track_focus(&self.outline.focus)
                        .on_key_down(
                            cx.listener(|ws, ev, window, cx| ws.outline_key(ev, window, cx)),
                        )
                        .flex_1()
                        .min_h(px(0.))
                        .flex()
                        .flex_col()
                        .when(empty, |d| {
                            d.child(
                                div()
                                    .px_2()
                                    .text_color(crate::appearance::current().muted)
                                    .child("No headings"),
                            )
                        })
                        .child(list),
                )
                .into_any_element(),
        )
    }
}

/// The row of heading `id`: `hint` if it still is (it is, unless the
/// rows changed), else wherever it is.
fn row_of(rows: &[Row], id: u64, hint: usize) -> Option<usize> {
    match rows.get(hint) {
        Some(r) if r.id == id => Some(hint),
        _ => rows.iter().position(|r| r.id == id),
    }
}

#[cfg(test)]
mod tests {
    use super::Workspace;
    use crate::Editor;
    use gpui_kit::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};

    const SHORTCUT: &str = if cfg!(target_os = "macos") {
        "cmd-alt-shift-g"
    } else {
        "ctrl-alt-shift-g"
    };

    const DOC: &str = "intro\n\n# One\n\ntext\n\n## Two\n\n### Three\n\n# Four\n";

    struct Win {
        ws: Entity<Workspace>,
        editor: Entity<Editor>,
        cx: VisualTestContext,
        _dir: tempfile::TempDir,
    }

    fn window(cx: &mut TestAppContext, text: &str) -> Win {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.md");
        std::fs::write(&p, text).unwrap();
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let ws = cx.new(|cx| Workspace::new(None, vec![p], window, cx));
            *keep.borrow_mut() = Some(ws.clone());
            gpui_kit::base::Root::new(ws, window, cx)
        });
        let ws: Entity<Workspace> = slot.borrow().clone().unwrap();
        let mut cx = VisualTestContext::from_window(w.into(), cx);
        cx.run_until_parked();
        let editor = ws.read_with(&cx, |ws, _| ws.active_editor().cloned().unwrap());
        let focus = editor.read_with(&cx, |e, _| e.focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.run_until_parked();
        Win {
            ws,
            editor,
            cx,
            _dir: d,
        }
    }

    fn row(title: &str) -> &'static str {
        format!("outline-row-{title}").leak()
    }

    impl Win {
        fn keys(&mut self, keys: &str) {
            self.cx.simulate_keystrokes(keys);
            self.cx.run_until_parked();
        }

        /// The rows drawn: (title, the keyboard's row, expanded if it
        /// has children).
        fn items(&mut self) -> Vec<(String, bool, Option<bool>)> {
            let cursor = self.ws.read_with(&self.cx, |ws, _| ws.outline.cursor);
            let rows = self
                .editor
                .update(&mut self.cx, |e, _| e.outline_view().rows);
            rows.iter()
                .filter(|r| self.cx.debug_bounds(row(&r.title)).is_some())
                .map(|r| {
                    let expanded = r.has_children.then_some(r.expanded);
                    (r.title.to_string(), cursor == Some(r.id), expanded)
                })
                .collect()
        }

        fn shown(&mut self) -> bool {
            self.ws.read_with(&self.cx, |ws, _| ws.outline.shown)
        }

        fn panel_has_keyboard(&mut self) -> bool {
            let f = self
                .ws
                .read_with(&self.cx, |ws, _| ws.outline.focus.clone());
            self.cx.update(|window, _| f.is_focused(window))
        }

        fn in_document(&mut self) -> bool {
            let f = self.editor.read_with(&self.cx, |e, _| e.focus.clone());
            self.cx.update(|window, _| f.is_focused(window))
        }

        fn caret_text(&mut self) -> String {
            self.editor.read_with(&self.cx, |e, _| {
                let t = e.buffer.text();
                t.get(e.caret..)
                    .unwrap_or_default()
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string()
            })
        }
    }

    #[gpui_kit::test]
    fn the_shortcut_shows_the_outline_with_the_keyboard_and_hides_it(cx: &mut TestAppContext) {
        let mut w = window(cx, DOC);
        assert!(!w.shown());
        assert!(w.items().is_empty());
        w.keys(SHORTCUT);
        assert!(w.shown());
        assert!(w.panel_has_keyboard());
        // The last choice is the setting new windows start with.
        assert!(w.cx.update(|_, cx| super::OutlinePanel::new(cx).shown));
        let ribbon = w.ws.read_with(&w.cx, |ws, _| ws.ribbon.clone());
        assert!(ribbon.read_with(&w.cx, |r, _| r.outline_shown()));
        let labels: Vec<String> = w.items().into_iter().map(|i| i.0).collect();
        assert_eq!(labels, ["One", "Two", "Three", "Four"]);
        w.keys(SHORTCUT);
        assert!(!w.shown());
        // Hidden, the Document keeps no index for it.
        assert!(!w.editor.read_with(&w.cx, |e, _| e.live.outline_index));
        assert!(w.items().is_empty());
        assert!(w.in_document());
        assert!(!ribbon.read_with(&w.cx, |r, _| r.outline_shown()));
    }

    /// The Ribbon's Outline (here by KeyTips, through the same dispatch as
    /// the button) leaves the keyboard in the panel it showed.
    #[gpui_kit::test]
    fn the_ribbons_outline_leaves_the_keyboard_in_the_panel(cx: &mut TestAppContext) {
        let mut w = window(cx, DOC);
        let keytips = crate::ribbon::default_keytips_shortcut();
        w.keys(keytips);
        w.keys("w o");
        assert!(w.shown());
        assert!(w.panel_has_keyboard());
        // Hidden the same way, the keyboard goes back to the Document.
        w.keys(keytips);
        w.keys("w o");
        assert!(!w.shown());
        assert!(w.in_document());
    }

    /// The shortcut with the Command Palette open closes it, and the panel
    /// takes the keyboard.
    #[gpui_kit::test]
    fn the_shortcut_closes_an_open_overlay(cx: &mut TestAppContext) {
        let mut w = window(cx, DOC);
        w.ws.update_in(&mut w.cx, |ws, window, cx| {
            ws.toggle_overlay(crate::overlay::Kind::Palette, window, cx)
        });
        w.cx.run_until_parked();
        let open = |w: &mut Win| w.ws.read_with(&w.cx, |ws, _| ws.overlay_view().is_some());
        assert!(open(&mut w));
        w.keys(SHORTCUT);
        assert!(w.shown());
        assert!(!open(&mut w));
        assert!(w.panel_has_keyboard());
    }

    #[gpui_kit::test]
    fn the_keyboard_moves_folds_and_goes_to_a_heading(cx: &mut TestAppContext) {
        let mut w = window(cx, DOC);
        w.keys(SHORTCUT);
        // The caret is before any heading: the first row has the keyboard.
        assert_eq!(w.items()[0], ("One".into(), true, Some(true)));
        w.keys("down");
        assert!(w.items()[1].1);
        // Left collapses Two; Left again goes to its parent, One.
        w.keys("left");
        assert_eq!(w.items()[1], ("Two".into(), true, Some(false)));
        assert_eq!(w.items().len(), 3);
        w.keys("left");
        assert!(w.items()[0].1);
        w.keys("down right");
        assert_eq!(w.items().len(), 4);
        // Space shows a heading and keeps the keyboard; Enter goes there.
        w.keys("end space");
        assert_eq!(w.caret_text(), "# Four");
        assert!(w.panel_has_keyboard());
        w.keys("up enter");
        assert_eq!(w.caret_text(), "### Three");
        assert!(w.in_document());
        // The caret's heading is the panel's row.
        assert!(w.items()[2].1);
        w.keys(SHORTCUT);
        w.keys(SHORTCUT);
        w.keys("escape");
        assert!(w.in_document());
    }

    #[gpui_kit::test]
    fn a_click_goes_to_the_heading_and_scrolls_it_to_the_top(cx: &mut TestAppContext) {
        let mut doc = String::from("# Top\n\n");
        for i in 0..200 {
            doc.push_str(&format!("line {i}\n\n"));
        }
        doc.push_str("# Deep\n\n");
        for i in 0..200 {
            doc.push_str(&format!("more {i}\n\n"));
        }
        let mut w = window(cx, &doc);
        w.keys(SHORTCUT);
        let at = w.cx.debug_bounds(row("Deep")).unwrap().center();
        w.cx.simulate_click(at, Modifiers::none());
        w.cx.run_until_parked();
        assert_eq!(w.caret_text(), "# Deep");
        assert!(w.in_document());
        let (scroll, top) = w.editor.update(&mut w.cx, |e, _| {
            let line = e.buffer.line_of(e.caret);
            (f32::from(e.scroll_y), e.geometry().y_of(line))
        });
        // The heading's line at the top, below the margin.
        assert!((scroll - top).abs() < 1.0, "{scroll} vs {top}");
        assert!(w.items()[1].1);
    }

    /// A jump whose scroll was called off before the view was drawn does
    /// not scroll a later caret move to the top.
    #[gpui_kit::test]
    fn a_jump_called_off_is_not_kept(cx: &mut TestAppContext) {
        let mut w = window(cx, DOC);
        w.editor.update(&mut w.cx, |e, cx| {
            let four = e.outline_view().rows[3].id;
            assert!(e.go_to_heading(four));
            e.follow_caret = false;
            cx.notify();
        });
        w.cx.run_until_parked();
        assert!(!w.editor.read_with(&w.cx, |e, _| e.reveal_top));
    }

    #[gpui_kit::test]
    fn the_panel_follows_edits_and_tabs(cx: &mut TestAppContext) {
        let mut w = window(cx, DOC);
        w.keys(SHORTCUT);
        w.keys("escape");
        let end = w.editor.read_with(&w.cx, |e, _| e.buffer.len_bytes());
        w.editor.update(&mut w.cx, |e, cx| {
            e.replace_range(end..end, "\n## *Five*", true);
            cx.notify();
        });
        w.cx.run_until_parked();
        let labels: Vec<String> = w.items().into_iter().map(|i| i.0).collect();
        assert_eq!(labels, ["One", "Two", "Three", "Four", "Five"]);
        // A new tab without headings: an empty Outline; the first
        // Document no longer keeps an index for it.
        w.ws.update_in(&mut w.cx, |ws, window, cx| ws.add_tab(None, window, cx));
        w.cx.run_until_parked();
        assert!(!w.editor.read_with(&w.cx, |e, _| e.live.outline_index));
        assert!(w.items().is_empty());
        assert!(w.cx.debug_bounds("outline-panel").is_some());
    }

    /// A Folder window with no Document open shows no panel; it comes with
    /// the first Document.
    #[gpui_kit::test]
    fn no_document_no_panel(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let folder = d.path().to_path_buf();
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let ws = cx.new(|cx| Workspace::new(Some(folder), vec![], window, cx));
            *keep.borrow_mut() = Some(ws.clone());
            gpui_kit::base::Root::new(ws, window, cx)
        });
        let ws: Entity<Workspace> = slot.borrow().clone().unwrap();
        let mut cx = VisualTestContext::from_window(w.into(), cx);
        cx.run_until_parked();
        let focus = ws.read_with(&cx, |ws, _| ws.focus.clone());
        cx.update(|window, cx| window.focus(&focus, cx));
        cx.simulate_keystrokes(SHORTCUT);
        cx.run_until_parked();
        assert!(ws.read_with(&cx, |ws, _| ws.outline.shown));
        assert!(cx.debug_bounds("outline-panel").is_none());
        // The keyboard stays where it was: there is no panel to take it.
        assert!(cx.update(|window, _| focus.is_focused(window)));
        ws.update_in(&mut cx, |ws, window, cx| ws.add_tab(None, window, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("outline-panel").is_some());
    }

    #[gpui_kit::test]
    fn an_external_reload_updates_the_panel(cx: &mut TestAppContext) {
        let mut w = window(cx, DOC);
        w.keys(SHORTCUT);
        let path = w._dir.path().join("a.md");
        std::fs::write(&path, "# Theirs\n\nSetext *too*\n---\n").unwrap();
        w.editor.update(&mut w.cx, |e, cx| {
            // A clean Document reloads silently.
            e.check_disk();
            cx.notify();
        });
        w.cx.run_until_parked();
        let labels: Vec<String> = w.items().into_iter().map(|i| i.0).collect();
        assert_eq!(labels, ["Theirs", "Setext too"]);
    }

    const FOCUS_OTHER: &str = if cfg!(target_os = "macos") {
        "cmd-alt-shift-p"
    } else {
        "ctrl-alt-shift-p"
    };

    const TITLES: [&str; 4] = ["One", "Two", "Three", "Four"];

    impl Win {
        /// What the panel drew: its rows' titles and the highlighted
        /// heading's. It must be following the focused pane's view.
        fn drawn(&mut self) -> (Vec<String>, Option<String>) {
            let (view, followed, target) = self.ws.update(&mut self.cx, |ws, cx| {
                let target = ws.outline_target().map(|(e, v)| (e.entity_id(), v));
                (ws.outline_rows(cx), ws.outline.followed, target)
            });
            let (editor, view_id, current) = followed.expect("the panel was drawn");
            assert_eq!(
                target,
                Some((editor, view_id)),
                "it follows the focused view"
            );
            let rows = view.map(|v| v.rows).unwrap_or_default();
            let titles = rows
                .iter()
                .filter(|r| self.cx.debug_bounds(row(&r.title)).is_some())
                .map(|r| r.title.to_string())
                .collect();
            let current = current
                .and_then(|id| rows.iter().find(|r| r.id == id))
                .map(|r| r.title.to_string());
            (titles, current)
        }

        /// Move the resident view's caret to the start of `text`.
        fn caret_to(&mut self, text: &str) {
            let text = text.to_string();
            self.editor.update(&mut self.cx, |e, cx| {
                let at = e.buffer.text().find(&text).unwrap();
                e.move_to(at, false, false);
                cx.notify();
            });
            self.cx.run_until_parked();
        }

        fn split(&mut self) {
            self.ws.update_in(&mut self.cx, |ws, window, cx| {
                ws.split(crate::workspace::SplitAxis::Right, window, cx)
            });
            self.cx.run_until_parked();
        }

        /// The views of the focused pane's tab and of the other pane's.
        fn views(&mut self) -> (crate::views::ViewId, Option<crate::views::ViewId>) {
            self.ws.read_with(&self.cx, |ws, _| {
                let other = ws.other.as_ref().map(|p| p.tabs[p.active].view);
                (ws.tabs[ws.active].view, other)
            })
        }
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// The panel shows the focused pane's Document and highlights its
    /// view's caret, through a focus move by Focus Other Pane or by any
    /// other path (a click, Tab), a Document opened in a pane, Move Tab
    /// and Close Split.
    #[gpui_kit::test]
    fn the_panel_follows_the_focused_pane(cx: &mut TestAppContext) {
        let mut w = window(cx, DOC);
        let b = w._dir.path().join("b.md");
        std::fs::write(&b, "# Bee\n\n## Sting\n").unwrap();
        w.keys(SHORTCUT);
        w.keys("escape");
        w.caret_to("### Three");
        // The new pane's view of the Document, its caret moved on.
        w.split();
        w.caret_to("# Four");
        assert_eq!(w.drawn(), (strings(&TITLES), Some("Four".into())));
        w.keys(FOCUS_OTHER);
        assert_eq!(w.drawn(), (strings(&TITLES), Some("Three".into())));
        let (_, other) = w.views();
        let focus = w
            .editor
            .read_with(&w.cx, |e, _| e.focus_of(other.unwrap()).unwrap());
        w.cx.update(|window, cx| window.focus(&focus, cx));
        w.cx.run_until_parked();
        assert_eq!(w.drawn().1.as_deref(), Some("Four"));
        // Another Document in the focused pane; then back to the first.
        w.ws.update_in(&mut w.cx, |ws, window, cx| ws.open_path(b, window, cx));
        w.cx.run_until_parked();
        assert_eq!(w.drawn().0, ["Bee", "Sting"]);
        assert!(!w.editor.read_with(&w.cx, |e, _| e.live.outline_index));
        w.keys(FOCUS_OTHER);
        assert_eq!(w.drawn(), (strings(&TITLES), Some("Three".into())));
        // Moved to the pane that shows it too, that pane's view stays.
        w.ws.update_in(&mut w.cx, |ws, window, cx| {
            ws.move_tab_to_other_pane(window, cx)
        });
        w.cx.run_until_parked();
        assert!(!w.ws.read_with(&w.cx, |ws, _| ws.is_split()));
        assert_eq!(w.drawn(), (strings(&TITLES), Some("Four".into())));
        // Close Split keeps the focused pane's view.
        w.split();
        w.caret_to("## Two");
        w.keys(FOCUS_OTHER);
        assert_eq!(w.drawn().1.as_deref(), Some("Four"));
        w.keys(FOCUS_OTHER);
        w.ws.update_in(&mut w.cx, |ws, window, cx| ws.close_split(window, cx));
        w.cx.run_until_parked();
        assert_eq!(w.drawn(), (strings(&TITLES), Some("Two".into())));
    }

    /// A heading chosen in the panel moves the focused pane's view of the
    /// Document only, even while the other pane's view is the resident one,
    /// and gives that view the keyboard.
    #[gpui_kit::test]
    fn a_jump_moves_only_the_focused_view(cx: &mut TestAppContext) {
        let mut w = window(cx, DOC);
        w.split();
        let (mine, other) = w.views();
        let other = other.unwrap();
        w.keys(SHORTCUT);
        assert!(w.panel_has_keyboard());
        w.editor.update(&mut w.cx, |e, cx| {
            assert!(e.make_resident(other));
            cx.notify();
        });
        w.cx.run_until_parked();
        w.keys("end enter");
        let four = DOC.find("# Four").unwrap();
        let (resident, mine_at, other_at, other_top) = w.editor.update(&mut w.cx, |e, _| {
            let at = |e: &mut Editor, v| e.with_view(v, |e| (e.caret, e.reveal_top)).unwrap();
            (e.view_id(), at(e, mine).0, at(e, other).0, at(e, other).1)
        });
        assert_eq!(mine_at, four);
        assert_eq!(other_at, 0, "the other pane's caret stays");
        assert!(!other_top);
        assert_eq!(resident, mine);
        let focus = w.editor.read_with(&w.cx, |e, _| e.focus_of(mine).unwrap());
        assert!(w.cx.update(|window, _| focus.is_focused(window)));
        assert_eq!(w.drawn().1.as_deref(), Some("Four"));
    }

    /// A Document in Source Mode in one pane and Live Preview in the other
    /// is outlined right; with every view in Source Mode, its block index
    /// is kept only while the panel shows it.
    #[gpui_kit::test]
    fn source_mode_in_one_pane(cx: &mut TestAppContext) {
        use crate::live::ViewMode;
        let mut w = window(cx, DOC);
        w.keys(SHORTCUT);
        w.keys("escape");
        w.split();
        let append = |w: &mut Win, text: &'static str| {
            w.editor.update(&mut w.cx, |e, cx| {
                let end = e.buffer.len_bytes();
                e.replace_range(end..end, text, true);
                cx.notify();
            });
            w.cx.run_until_parked();
        };
        w.editor
            .update(&mut w.cx, |e, _| e.set_view_mode(ViewMode::Source));
        append(&mut w, "\n# Five\n");
        assert_eq!(w.drawn().0, [&TITLES[..], &["Five"]].concat());
        w.keys(FOCUS_OTHER);
        assert_eq!(w.drawn().0, [&TITLES[..], &["Five"]].concat());
        w.editor
            .update(&mut w.cx, |e, _| e.set_view_mode(ViewMode::Source));
        append(&mut w, "\n## Six\n");
        assert_eq!(w.drawn().0, [&TITLES[..], &["Five", "Six"]].concat());
        assert!(w.editor.read_with(&w.cx, |e, _| e.live.outline_index));
        // Hidden: no view draws from the index, so it goes.
        w.keys(SHORTCUT);
        assert!(!w.shown());
        w.editor.update(&mut w.cx, |e, _| {
            assert!(!e.live.outline_index);
            e.refresh_live_for_tests();
            assert!(e.live.blocks().blocks().is_empty());
        });
        append(&mut w, "\n# Seven\n");
        w.keys(SHORTCUT);
        assert_eq!(
            w.drawn().0,
            [&TITLES[..], &["Five", "Six", "Seven"]].concat()
        );
    }
}
