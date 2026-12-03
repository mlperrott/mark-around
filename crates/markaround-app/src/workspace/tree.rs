//! The Folder tree panel: its rows, and its keys, as the Outline panel
//! has (`outline.rs`): Up and Down, Home and End move; Left collapses a
//! folder or goes to its parent; Right expands a folder or goes into it;
//! Enter opens a file or toggles a folder; Escape goes back to the
//! Document. Focus File Tree (`FocusFileTree`) gives it the keyboard.

use super::Workspace;
use crate::folder::{FolderTree, Row};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;

const ROW_H: f32 = 22.0;
const WIDTH: f32 = 240.0;
/// Indent per tree depth.
const INDENT: f32 = 14.0;

/// The window's Folder tree panel: whether it is hidden, and the
/// keyboard's place in it.
pub(crate) struct TreePanel {
    /// Hidden by the View tab's File Tree.
    pub hidden: bool,
    pub focus: FocusHandle,
    pub scroll: UniformListScrollHandle,
    /// The keyboard's row, by its entry's key.
    cursor: Option<PathBuf>,
    /// Its index when last seen, to find it again without a search.
    cursor_row: usize,
}

impl TreePanel {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self {
            hidden: false,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            cursor: None,
            cursor_row: 0,
        }
    }
}

impl Workspace {
    /// Give the Folder tree the keyboard, showing it if it was hidden. A
    /// window without a Folder has no tree.
    pub(crate) fn focus_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.folder.is_none() {
            return;
        }
        self.close_overlay(window, cx);
        if self.tree.hidden {
            self.toggle_tree(window, cx);
        }
        self.tree.cursor = None;
        self.tree.focus.focus(window, cx);
        cx.notify();
    }

    /// The keyboard's row: kept while it is listed, else the active
    /// Document's, else the first.
    fn tree_cursor(&self, rows: &[Row]) -> Option<usize> {
        let active = self.tabs.get(self.active).and_then(|t| t.key.as_ref());
        let find = |key: &PathBuf, hint: usize| match rows.get(hint) {
            Some(r) if &r.entry.key == key => Some(hint),
            _ => rows.iter().position(|r| &r.entry.key == key),
        };
        self.tree
            .cursor
            .as_ref()
            .and_then(|k| find(k, self.tree.cursor_row))
            .or_else(|| active.and_then(|k| find(k, 0)))
            .or((!rows.is_empty()).then_some(0))
    }

    /// A key pressed while the tree has the keyboard.
    fn tree_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = ev.keystroke.modifiers;
        if m.control || m.alt || m.platform || m.shift {
            return;
        }
        let Some(rows) = self.folder.as_ref().map(FolderTree::rows) else {
            return;
        };
        let key = ev.keystroke.key.as_str();
        if key == "escape" {
            self.focus_editor(window, cx);
            cx.stop_propagation();
            return;
        }
        let Some(at) = self.tree_cursor(&rows) else {
            return;
        };
        let row = &rows[at];
        let mut to = at;
        match key {
            "up" => to = at.saturating_sub(1),
            "down" => to = (at + 1).min(rows.len() - 1),
            "home" => to = 0,
            "end" => to = rows.len() - 1,
            "left" => {
                if row.entry.is_dir && row.expanded {
                    self.open_entry(&row.entry, window, cx);
                } else if let Some(p) = rows[..at].iter().rposition(|r| r.depth < row.depth) {
                    to = p;
                }
            }
            "right" => {
                if row.entry.is_dir && !row.expanded {
                    self.open_entry(&row.entry, window, cx);
                } else if rows.get(at + 1).is_some_and(|r| r.depth > row.depth) {
                    to = at + 1;
                }
            }
            "enter" => {
                // A folder toggles, and keeps the keyboard; a Markdown file
                // opens and takes it. Other files do not open.
                self.tree.cursor = Some(row.entry.key.clone());
                self.open_entry(&row.entry.clone(), window, cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
            _ => return,
        }
        self.tree.cursor = rows.get(to).map(|r| r.entry.key.clone());
        self.tree.cursor_row = to;
        self.tree.scroll.scroll_to_item(to, ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }

    /// The Folder tree, while the window has a Folder and it is shown.
    pub(super) fn sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let f = self.folder.as_ref().filter(|_| !self.tree.hidden)?;
        let rows = f.rows();
        let (name, root_error, empty) =
            (f.name(), f.root_error().map(str::to_string), f.is_empty());
        let cursor_row = self.tree_cursor(&rows);
        self.tree.cursor = cursor_row
            .and_then(|i| rows.get(i))
            .map(|r| r.entry.key.clone());
        self.tree.cursor_row = cursor_row.unwrap_or(0);
        let focused = self.tree.focus.contains_focused(window, cx);
        let active = self.tabs.get(self.active).and_then(|t| t.key.clone());
        let ws = cx.entity().downgrade();
        let list = uniform_list("tree", rows.len(), move |range, _, _| {
            range
                .filter_map(|ix| {
                    let row = rows.get(ix)?.clone();
                    let opens = row.entry.is_dir || row.entry.opens();
                    let current = active.as_ref() == Some(&row.entry.key);
                    let is_cursor = cursor_row == Some(ix);
                    let marker = match (row.entry.is_dir, row.expanded) {
                        (true, true) => "▾",
                        (true, false) => "▸",
                        _ => "",
                    };
                    let label = match &row.error {
                        Some(e) => format!("{} ({e})", row.entry.name),
                        None => row.entry.name.clone(),
                    };
                    let selector = format!("tree-row-{}", row.entry.name);
                    let ws = ws.clone();
                    Some(
                        div()
                            .id(ix)
                            .debug_selector(move || selector)
                            .role(Role::TreeItem)
                            .aria_label(label.clone())
                            .aria_level(row.depth + 1)
                            .aria_selected(is_cursor)
                            .when(row.entry.is_dir, |d| d.aria_expanded(row.expanded))
                            .when(is_cursor, |d| d.aria_active_descendant())
                            .h(px(ROW_H))
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_1()
                            .pl(px(8. + INDENT * row.depth as f32))
                            .pr_2()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .when(current, |d| d.bg(rgb(0xddf4ff)))
                            // The focus ring: always a border, so the
                            // row does not shift when it gets one.
                            .border_1()
                            .border_color(if is_cursor && focused {
                                rgb(0x0969da)
                            } else {
                                rgba(0x00000000)
                            })
                            // Every file is listed; only Markdown opens.
                            .text_color(if opens { rgb(0x1f2328) } else { rgb(0x8c959f) })
                            .when(opens, |d| d.cursor_pointer())
                            .child(div().w(px(10.)).child(marker))
                            .child(label)
                            .on_click(move |_, window, cx| {
                                let _ = ws.update(cx, |ws, cx| {
                                    ws.tree.cursor = Some(row.entry.key.clone());
                                    ws.tree.cursor_row = ix;
                                    ws.open_entry(&row.entry, window, cx)
                                });
                            }),
                    )
                })
                .collect()
        })
        .track_scroll(&self.tree.scroll)
        .flex_1();
        Some(
            div()
                .w(px(WIDTH))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .border_r_1()
                .border_color(rgb(0xd0d7de))
                .bg(rgb(0xf6f8fa))
                .text_size(px(13.0))
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name.clone()),
                )
                .children(root_error.map(|e| div().px_2().text_color(rgb(0xb91c1c)).child(e)))
                .children(
                    empty.then(|| div().px_2().text_color(rgb(0x57606a)).child("No files yet")),
                )
                .child(
                    div()
                        .id("folder-tree")
                        .role(Role::Tree)
                        .aria_label(name)
                        .track_focus(&self.tree.focus)
                        .on_key_down(cx.listener(|ws, ev, window, cx| ws.tree_key(ev, window, cx)))
                        .flex_1()
                        .min_h(px(0.))
                        .flex()
                        .flex_col()
                        .child(list),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Workspace;
    use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
    use std::fs;

    const SHORTCUT: &str = if cfg!(target_os = "macos") {
        "cmd-alt-shift-x"
    } else {
        "ctrl-alt-shift-x"
    };

    struct Win {
        ws: Entity<Workspace>,
        cx: VisualTestContext,
        _dir: tempfile::TempDir,
    }

    /// A Folder window on `a.md`, `b.txt` and `sub/c.md`, with `a.md`
    /// open and the keyboard in it.
    fn window(cx: &mut TestAppContext) -> Win {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a.md"), "a\n").unwrap();
        fs::write(d.path().join("b.txt"), "b\n").unwrap();
        fs::create_dir(d.path().join("sub")).unwrap();
        fs::write(d.path().join("sub/c.md"), "c\n").unwrap();
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        let (dir, a) = (d.path().to_path_buf(), d.path().join("a.md"));
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let ws = cx.new(|cx| Workspace::new(Some(dir), vec![a], window, cx));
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
        Win { ws, cx, _dir: d }
    }

    impl Win {
        fn keys(&mut self, keys: &str) {
            self.cx.simulate_keystrokes(keys);
            self.cx.run_until_parked();
        }

        fn tree_has_keyboard(&mut self) -> bool {
            let f = self.ws.read_with(&self.cx, |ws, _| ws.tree.focus.clone());
            self.cx.update(|window, _| f.is_focused(window))
        }

        /// The keyboard's row, by name.
        fn cursor(&mut self) -> String {
            self.ws.read_with(&self.cx, |ws, _| {
                let rows = ws.folder.as_ref().unwrap().rows();
                rows[ws.tree.cursor_row].entry.name.clone()
            })
        }

        fn active(&mut self) -> String {
            self.ws.read_with(&self.cx, |ws, cx| {
                ws.active_editor().unwrap().read(cx).file_name()
            })
        }

        /// The names of the rows drawn.
        fn items(&mut self) -> Vec<String> {
            let rows = self
                .ws
                .read_with(&self.cx, |ws, _| ws.folder.as_ref().unwrap().rows());
            rows.iter()
                .map(|r| r.entry.name.clone())
                .filter(|n| {
                    let sel: &'static str = format!("tree-row-{n}").leak();
                    self.cx.debug_bounds(sel).is_some()
                })
                .collect()
        }
    }

    /// The shortcut gives the tree the keyboard, on the open Document's
    /// row; the arrows move through it and fold folders; Enter opens a
    /// file; Escape goes back to the Document.
    #[gpui_kit::test]
    fn the_folder_tree_works_from_the_keyboard(cx: &mut TestAppContext) {
        let mut w = window(cx);
        assert!(!w.tree_has_keyboard());
        w.keys(SHORTCUT);
        assert!(w.tree_has_keyboard());
        assert_eq!(w.cursor(), "a.md");
        assert_eq!(w.items(), ["sub", "a.md", "b.txt"]);
        w.keys("end");
        assert_eq!(w.cursor(), "b.txt");
        // Enter on a file that does not open does nothing.
        w.keys("enter");
        assert!(w.tree_has_keyboard());
        assert_eq!(w.active(), "a.md");
        w.keys("home");
        assert_eq!(w.cursor(), "sub");
        // Right expands, then goes in; Left goes out, then collapses.
        w.keys("right");
        assert_eq!(w.items(), ["sub", "c.md", "a.md", "b.txt"]);
        assert_eq!(w.cursor(), "sub");
        w.keys("right");
        assert_eq!(w.cursor(), "c.md");
        w.keys("left");
        assert_eq!(w.cursor(), "sub");
        w.keys("left");
        assert_eq!(w.items(), ["sub", "a.md", "b.txt"]);
        w.keys("down up down");
        assert_eq!(w.cursor(), "a.md");
        // Escape: back to the Document, which kept its place.
        w.keys("escape");
        assert!(!w.tree_has_keyboard());
        w.keys(SHORTCUT);
        w.keys("home right");
        w.keys("down enter");
        assert_eq!(w.active(), "c.md");
        assert!(!w.tree_has_keyboard());
    }

    /// Hiding the tree while it has the keyboard gives it back to the
    /// Document; the shortcut shows a hidden tree.
    #[gpui_kit::test]
    fn hiding_the_tree_returns_the_keyboard(cx: &mut TestAppContext) {
        let mut w = window(cx);
        w.keys(SHORTCUT);
        w.cx.dispatch_action(crate::ribbon::ToggleFileTree);
        w.cx.run_until_parked();
        assert!(w.ws.read_with(&w.cx, |ws, _| ws.tree.hidden));
        assert!(!w.tree_has_keyboard());
        let editor =
            w.ws.read_with(&w.cx, |ws, _| ws.active_editor().cloned().unwrap());
        let focus = editor.read_with(&w.cx, |e, _| e.focus.clone());
        assert!(w.cx.update(|window, _| focus.is_focused(window)));
        w.keys(SHORTCUT);
        assert!(!w.ws.read_with(&w.cx, |ws, _| ws.tree.hidden));
        assert!(w.tree_has_keyboard());
    }
}
