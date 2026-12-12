//! The Folder tree panel: its rows, and its keys, as the Outline panel
//! has (`outline.rs`): Up and Down, Home and End move; Left collapses a
//! folder or goes to its parent; Right expands a folder or goes into it;
//! Enter opens a file or toggles a folder; Escape goes back to the
//! Document. Focus File Tree (`FocusFileTree`) gives it the keyboard.

use super::Workspace;
use crate::folder::{FolderTree, Row};
use crate::tab_order::TabSection as _;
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
    /// The keyboard's row, by its entry's path: a symlink and its target
    /// share a key, and are two rows.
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
    /// Document's (by key: a Document is matched through symlinks), else
    /// the first.
    fn tree_cursor(&self, rows: &[Row]) -> Option<usize> {
        let active = self.tabs.get(self.active).and_then(|t| t.key.as_ref());
        let hint = self.tree.cursor_row;
        self.tree
            .cursor
            .as_ref()
            .and_then(|p| match rows.get(hint) {
                Some(r) if &r.entry.path == p => Some(hint),
                _ => rows.iter().position(|r| &r.entry.path == p),
            })
            .or_else(|| active.and_then(|k| rows.iter().position(|r| &r.entry.key == k)))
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
                self.tree.cursor = Some(row.entry.path.clone());
                self.tree.cursor_row = at;
                self.open_entry(&row.entry.clone(), window, cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
            _ => return,
        }
        self.tree.cursor = rows.get(to).map(|r| r.entry.path.clone());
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
        let cursor = cursor_row
            .and_then(|i| rows.get(i))
            .map(|r| r.entry.path.clone());
        // A new keyboard row (the tree just took the keyboard, or its row
        // went from the disk) is brought into view, so its focus ring and
        // active descendant are drawn.
        if cursor != self.tree.cursor {
            if let Some(i) = cursor_row {
                self.tree.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
            }
        }
        self.tree.cursor = cursor;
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
                            .when(current, |d| d.bg(crate::appearance::current().selected_bg))
                            // The focus ring: always a border, so the
                            // row does not shift when it gets one.
                            .border_1()
                            .border_color(if is_cursor && focused {
                                crate::appearance::current().accent
                            } else {
                                transparent_black().into()
                            })
                            // Every file is listed; only Markdown opens.
                            .text_color(if opens {
                                crate::appearance::current().text
                            } else {
                                crate::appearance::current().faint
                            })
                            .when(opens, |d| d.cursor_pointer())
                            .child(div().w(px(10.)).child(marker))
                            .child(label)
                            .on_click(move |_, window, cx| {
                                let _ = ws.update(cx, |ws, cx| {
                                    ws.tree.cursor = Some(row.entry.path.clone());
                                    ws.tree.cursor_row = ix;
                                    ws.open_entry(&row.entry, window, cx);
                                    // A file that does not open still
                                    // moves the ring.
                                    cx.notify();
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
                .tab_section(crate::tab_order::TREE)
                .flex()
                .flex_col()
                .border_r_1()
                .border_color(crate::appearance::current().border)
                .bg(crate::appearance::current().surface)
                .text_size(px(13.0))
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name.clone()),
                )
                .children(root_error.map(|e| {
                    div()
                        .px_2()
                        .text_color(crate::appearance::current().error)
                        .child(e)
                }))
                .children(empty.then(|| {
                    div()
                        .px_2()
                        .text_color(crate::appearance::current().muted)
                        .child("No files yet")
                }))
                .child(
                    div()
                        .id("folder-tree")
                        .debug_selector(|| "folder-tree".into())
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
    use std::path::PathBuf;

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
        let a = d.path().join("a.md");
        let mut w = folder_window(cx, d, vec![a]);
        let editor =
            w.ws.read_with(&w.cx, |ws, _| ws.active_editor().cloned().unwrap());
        let focus = editor.read_with(&w.cx, |e, _| e.focus.clone());
        w.cx.update(|window, cx| window.focus(&focus, cx));
        w.cx.run_until_parked();
        w
    }

    /// A window on Folder `d` with `open` open.
    fn folder_window(cx: &mut TestAppContext, d: tempfile::TempDir, open: Vec<PathBuf>) -> Win {
        crate::ribbon::init_for_tests(cx);
        cx.update(crate::bind_all_keys);
        let dir = d.path().to_path_buf();
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let ws = cx.new(|cx| Workspace::new(Some(dir), open, window, cx));
            *keep.borrow_mut() = Some(ws.clone());
            gpui_kit::base::Root::new(ws, window, cx)
        });
        let ws: Entity<Workspace> = slot.borrow().clone().unwrap();
        let cx = VisualTestContext::from_window(w.into(), cx);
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

    /// With no Document open, hiding the tree that has the keyboard by
    /// KeyTips leaves the keyboard on the Workspace, not on the tree that
    /// is gone: the Workspace's shortcuts still work.
    #[gpui_kit::test]
    fn hiding_the_tree_by_keytips_with_no_document_keeps_the_shortcuts(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a.md"), "a\n").unwrap();
        let mut w = folder_window(cx, d, vec![]);
        assert!(w.ws.read_with(&w.cx, |ws, _| ws.tabs.is_empty()));
        w.keys(SHORTCUT);
        assert!(w.tree_has_keyboard());
        w.keys(crate::ribbon::default_keytips_shortcut());
        w.keys("w");
        w.keys("t");
        assert!(w.ws.read_with(&w.cx, |ws, _| ws.tree.hidden));
        assert!(!w.tree_has_keyboard());
        let f = w.ws.read_with(&w.cx, |ws, _| ws.focus.clone());
        assert!(w.cx.update(|window, _| f.is_focused(window)));
        w.keys(SHORTCUT);
        assert!(!w.ws.read_with(&w.cx, |ws, _| ws.tree.hidden));
        assert!(w.tree_has_keyboard());
    }

    /// The keyboard's row is scrolled into view when the tree takes the
    /// keyboard, so its focus ring shows.
    #[gpui_kit::test]
    fn the_keyboard_row_is_scrolled_into_view(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        for i in 0..80 {
            fs::write(d.path().join(format!("f{i:02}.md")), "x\n").unwrap();
        }
        let last = d.path().join("f79.md");
        let mut w = folder_window(cx, d, vec![last]);
        w.keys(SHORTCUT);
        assert_eq!(w.cursor(), "f79.md");
        assert!(w.items().contains(&"f79.md".to_string()), "{:?}", w.items());
    }

    /// The cursor follows a row by its path, not the file it reaches: a
    /// symlink to a file lists that file twice, and when rows move the
    /// cursor stays on its own.
    #[cfg(unix)]
    #[gpui_kit::test]
    fn the_cursor_keeps_its_row_among_symlinked_twins(cx: &mut TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("a.md"), "a\n").unwrap();
        std::os::unix::fs::symlink(d.path().join("a.md"), d.path().join("b.md")).unwrap();
        fs::write(d.path().join("c.md"), "c\n").unwrap();
        let root = d.path().to_path_buf();
        let mut w = folder_window(cx, d, vec![]);
        w.keys(SHORTCUT);
        assert_eq!(w.cursor(), "a.md");
        w.keys("down");
        assert_eq!(w.cursor(), "b.md");
        // A file appears above: b.md moves down a row, onto where its
        // twin was.
        fs::write(root.join("0.md"), "0\n").unwrap();
        w.cx.executor().advance_clock(crate::workspace::FOLDER_POLL);
        w.cx.run_until_parked();
        assert_eq!(w.items(), ["0.md", "a.md", "b.md", "c.md"]);
        assert_eq!(w.cursor(), "b.md");
        w.keys("down");
        assert_eq!(w.cursor(), "c.md");
    }

    /// A click on a file that does not open still moves the focused
    /// tree's ring to it: the tree is drawn again.
    #[gpui_kit::test]
    fn a_click_on_a_file_that_does_not_open_moves_the_ring(cx: &mut TestAppContext) {
        let mut w = window(cx);
        w.keys(SHORTCUT);
        assert_eq!(w.cursor(), "a.md");
        let drawn = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = drawn.clone();
        let ws = w.ws.clone();
        w.cx.update(|_, cx| {
            cx.observe(&ws, move |_, _| count.set(count.get() + 1))
                .detach()
        });
        let b = w.cx.debug_bounds("tree-row-b.txt").unwrap();
        w.cx.simulate_click(b.center(), gpui_kit::Modifiers::none());
        w.cx.run_until_parked();
        assert_eq!(w.cursor(), "b.txt");
        assert!(w.tree_has_keyboard());
        assert!(drawn.get() > 0, "the tree was not drawn again");
    }
}
