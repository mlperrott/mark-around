//! A window's tabs (PRD 4.2): each tab is one Document's Editor.
//!
//! Closing a tab asks its Editor (`request_close`), which answers with a
//! `CloseEvent`. Closing the window asks each Dirty tab in turn and stops at
//! the first one the user keeps; closing the last tab closes the window.

use crate::lifecycle::CloseEvent;
use crate::Editor;
use gpui_kit::*;
use std::path::{Path, PathBuf};

actions!(markaround, [OpenFile, NewFile, CloseTab, NextTab, PrevTab]);

pub(crate) fn bind_keys(cx: &mut App) {
    // Cmd on macOS, Ctrl elsewhere. (GPUI's `secondary-` needs the OS passed
    // in, which `KeyBinding::new` doesn't do.)
    let (o, n, w) = if cfg!(target_os = "macos") {
        ("cmd-o", "cmd-n", "cmd-w")
    } else {
        ("ctrl-o", "ctrl-n", "ctrl-w")
    };
    cx.bind_keys([
        KeyBinding::new(o, OpenFile, Some("Workspace")),
        KeyBinding::new(n, NewFile, Some("Workspace")),
        KeyBinding::new(w, CloseTab, Some("Workspace")),
        KeyBinding::new("ctrl-tab", NextTab, Some("Workspace")),
        KeyBinding::new("ctrl-shift-tab", PrevTab, Some("Workspace")),
        KeyBinding::new("ctrl-pagedown", NextTab, Some("Workspace")),
        KeyBinding::new("ctrl-pageup", PrevTab, Some("Workspace")),
    ]);
}

struct Tab {
    editor: Entity<Editor>,
    _subscriptions: [Subscription; 2],
}

pub(crate) struct Workspace {
    tabs: Vec<Tab>,
    active: usize,
    /// The window is closing: Dirty tabs are being asked one at a time.
    closing_window: bool,
}

impl Workspace {
    /// A window with a tab per path, or one untitled tab.
    pub(crate) fn new(paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut ws = Self {
            tabs: vec![],
            active: 0,
            closing_window: false,
        };
        for p in paths {
            ws.open_path(p, window, cx);
        }
        if ws.tabs.is_empty() {
            ws.add_tab(None, window, cx);
        }
        ws
    }

    #[cfg(test)]
    pub(crate) fn editors(&self) -> impl Iterator<Item = &Entity<Editor>> {
        self.tabs.iter().map(|t| &t.editor)
    }

    pub(crate) fn active_editor(&self) -> Option<&Entity<Editor>> {
        self.tabs.get(self.active).map(|t| &t.editor)
    }

    /// Open `path` in a tab, or switch to the tab that already has it.
    pub(crate) fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let key = canonical(&path);
        if let Some(i) = self.tabs.iter().position(|t| {
            t.editor
                .read(cx)
                .path
                .as_deref()
                .is_some_and(|p| canonical(p) == key)
        }) {
            self.activate(i, window, cx);
            return;
        }
        // A lone untitled tab nobody typed in gives way to the opened file.
        let pristine = self.tabs.len() == 1 && {
            let e = self.tabs[0].editor.read(cx);
            e.path.is_none() && e.buffer.len_bytes() == 0 && !e.buffer.is_dirty()
        };
        if pristine {
            self.tabs.clear();
        }
        self.add_tab(Some(path), window, cx);
    }

    fn add_tab(&mut self, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| {
            let mut e = Editor::open(path, cx.focus_handle());
            e.watch(window, cx);
            e
        });
        let closed = cx.subscribe_in(&editor, window, |ws, editor, ev, window, cx| {
            ws.on_close_event(editor, *ev, window, cx)
        });
        // Redraw the tab strip when a tab's name or Dirty state changes.
        let changed = cx.observe(&editor, |_, _, cx| cx.notify());
        self.tabs.push(Tab {
            editor,
            _subscriptions: [closed, changed],
        });
        self.activate(self.tabs.len() - 1, window, cx);
    }

    fn activate(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(i) else {
            return;
        };
        self.active = i;
        tab.editor.read(cx).focus.clone().focus(window, cx);
        cx.notify();
    }

    fn cycle(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        if n > 0 {
            let i = (self.active as isize + by).rem_euclid(n) as usize;
            self.activate(i, window, cx);
        }
    }

    pub(crate) fn close_tab(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(i) else {
            return;
        };
        let editor = tab.editor.clone();
        // Show a Dirty tab before asking about it; a clean one just goes.
        if editor.read(cx).buffer.is_dirty() {
            self.activate(i, window, cx);
        }
        editor.update(cx, |e, cx| e.request_close(window, cx));
    }

    fn on_close_event(
        &mut self,
        editor: &Entity<Editor>,
        ev: CloseEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            CloseEvent::Kept => self.closing_window = false,
            CloseEvent::Closed => {
                let Some(i) = self.tabs.iter().position(|t| &t.editor == editor) else {
                    return;
                };
                self.tabs.remove(i);
                if self.tabs.is_empty() {
                    window.remove_window();
                    return;
                }
                let next = if self.active > i {
                    self.active - 1
                } else {
                    self.active.min(self.tabs.len() - 1)
                };
                self.activate(next, window, cx);
                if self.closing_window {
                    self.close_next_dirty(window, cx);
                }
            }
        }
    }

    /// The window wants to close. With Dirty tabs, ask each in turn and close
    /// the window once none are left; until then it stays open.
    pub(crate) fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self
            .tabs
            .iter()
            .any(|t| t.editor.read(cx).buffer.is_dirty())
        {
            return true;
        }
        if !self.closing_window {
            self.closing_window = true;
            self.close_next_dirty(window, cx);
        }
        false
    }

    fn close_next_dirty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self
            .tabs
            .iter()
            .position(|t| t.editor.read(cx).buffer.is_dirty())
        {
            Some(i) => self.close_tab(i, window, cx),
            None => window.remove_window(),
        }
    }

    fn open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(paths) = chosen.await.ok().and_then(Result::ok).flatten() else {
                return;
            };
            let _ = this.update_in(cx, |ws, window, cx| {
                for p in paths {
                    ws.open_path(p, window, cx);
                }
            });
        })
        .detach();
    }

    fn tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tabs = self.tabs.iter().enumerate().map(|(i, t)| {
            let e = t.editor.read(cx);
            let (name, dirty) = (e.file_name(), e.buffer.is_dirty());
            let active = i == self.active;
            div()
                .id(("tab", i))
                .flex()
                .items_center()
                .gap_1()
                .px_3()
                .py_1()
                .border_r_1()
                .border_color(rgb(0xd0d7de))
                .bg(if active { rgb(0xffffff) } else { rgb(0xeaeef2) })
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .cursor_pointer()
                .on_click(cx.listener(move |ws, _, window, cx| ws.activate(i, window, cx)))
                .child(name)
                .child(
                    div()
                        .id(("close", i))
                        .w(px(14.))
                        .text_color(rgb(0x57606a))
                        .cursor_pointer()
                        // The Dirty dot sits where the close button is, as
                        // in most editors; both close the tab.
                        .child(if dirty { "●" } else { "×" })
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            cx.stop_propagation();
                            ws.close_tab(i, window, cx)
                        })),
                )
        });
        div()
            .id("tabs")
            .flex()
            .overflow_x_scroll()
            .bg(rgb(0xeaeef2))
            .text_size(px(12.0))
            .border_b_1()
            .border_color(rgb(0xd0d7de))
            .children(tabs)
    }
}

fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("Workspace")
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|ws, _: &OpenFile, window, cx| ws.open_dialog(window, cx)))
            .on_action(cx.listener(|ws, _: &NewFile, window, cx| ws.add_tab(None, window, cx)))
            .on_action(
                cx.listener(|ws, _: &CloseTab, window, cx| ws.close_tab(ws.active, window, cx)),
            )
            .on_action(cx.listener(|ws, _: &NextTab, window, cx| ws.cycle(1, window, cx)))
            .on_action(cx.listener(|ws, _: &PrevTab, window, cx| ws.cycle(-1, window, cx)))
            .child(self.tab_strip(cx))
            .children(
                self.active_editor()
                    .cloned()
                    .map(|e| div().flex_1().min_h(px(0.)).child(e)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::Workspace;
    use gpui_kit::{TestAppContext, WindowHandle};
    use std::fs;
    use std::path::PathBuf;

    fn files(names: &[(&str, &str)]) -> (tempfile::TempDir, Vec<PathBuf>) {
        let dir = tempfile::tempdir().unwrap();
        let paths = names
            .iter()
            .map(|(n, text)| {
                let p = dir.path().join(n);
                fs::write(&p, text).unwrap();
                p
            })
            .collect();
        (dir, paths)
    }

    fn workspace(cx: &mut TestAppContext, paths: Vec<PathBuf>) -> WindowHandle<Workspace> {
        cx.add_window(move |window, cx| Workspace::new(paths, window, cx))
    }

    fn names(cx: &mut TestAppContext, w: WindowHandle<Workspace>) -> Vec<String> {
        w.update(cx, |ws, _, cx| {
            ws.editors().map(|e| e.read(cx).file_name()).collect()
        })
        .unwrap()
    }

    fn type_in(cx: &mut TestAppContext, w: WindowHandle<Workspace>, i: usize, s: &str) {
        w.update(cx, |ws, _, cx| {
            let e = ws.editors().nth(i).unwrap().clone();
            e.update(cx, |e, _| e.insert(s, true));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn opens_files_as_tabs_and_reuses_an_open_one(cx: &mut TestAppContext) {
        let (_d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
        let w = workspace(cx, p.clone());
        assert_eq!(names(cx, w), ["a.md", "b.md"]);
        w.update(cx, |ws, window, cx| {
            assert_eq!(ws.active, 1);
            // The same file by another spelling switches to its tab.
            let other = p[0].parent().unwrap().join(".").join("a.md");
            ws.open_path(other, window, cx);
            assert_eq!(ws.active, 0);
            assert_eq!(ws.tabs.len(), 2);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn an_opened_file_replaces_a_pristine_untitled_tab(cx: &mut TestAppContext) {
        let (_d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
        let w = workspace(cx, vec![]);
        assert_eq!(names(cx, w), ["Untitled.md"]);
        w.update(cx, |ws, window, cx| ws.open_path(p[0].clone(), window, cx))
            .unwrap();
        assert_eq!(names(cx, w), ["a.md"]);
        // A typed-in untitled tab stays.
        w.update(cx, |ws, window, cx| ws.add_tab(None, window, cx))
            .unwrap();
        type_in(cx, w, 1, "x");
        w.update(cx, |ws, window, cx| ws.open_path(p[1].clone(), window, cx))
            .unwrap();
        assert_eq!(names(cx, w), ["a.md", "Untitled.md", "b.md"]);
    }

    #[gpui_kit::test]
    fn closing_tabs_and_the_last_one_closes_the_window(cx: &mut TestAppContext) {
        let (_d, p) = files(&[("a.md", "a"), ("b.md", "b"), ("c.md", "c")]);
        let w = workspace(cx, p);
        w.update(cx, |ws, window, cx| {
            ws.activate(2, window, cx);
            ws.close_tab(0, window, cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(names(cx, w), ["b.md", "c.md"]);
        w.update(cx, |ws, window, cx| {
            ws.cycle(1, window, cx);
            assert_eq!(ws.active, 0, "wraps around");
            ws.cycle(-1, window, cx);
            assert_eq!(ws.active, 1);
            ws.close_tab(1, window, cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(names(cx, w), ["b.md"]);
        w.update(cx, |ws, window, cx| ws.close_tab(0, window, cx))
            .unwrap();
        cx.run_until_parked();
        assert!(w.update(cx, |_, _, _| ()).is_err(), "window closed");
    }

    #[gpui_kit::test]
    fn closing_the_window_asks_each_dirty_tab_until_one_is_kept(cx: &mut TestAppContext) {
        let (_d, p) = files(&[("a.md", "a"), ("b.md", "b"), ("c.md", "c")]);
        let w = workspace(cx, p.clone());
        type_in(cx, w, 0, "x");
        type_in(cx, w, 2, "z");
        let closes = w
            .update(cx, |ws, window, cx| ws.should_close(window, cx))
            .unwrap();
        assert!(!closes);
        assert!(cx.pending_prompt().unwrap().0.contains("a.md"));
        cx.simulate_prompt_answer("Don't Save");
        cx.run_until_parked();
        // a.md is gone; c.md is asked next.
        assert!(cx.pending_prompt().unwrap().0.contains("c.md"));
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        assert_eq!(names(cx, w), ["b.md", "c.md"]);
        w.update(cx, |ws, _, _| assert!(!ws.closing_window))
            .unwrap();
        assert_eq!(fs::read(&p[0]).unwrap(), b"a");
        // Again, saving this time: the window closes once nothing is Dirty.
        w.update(cx, |ws, window, cx| ws.should_close(window, cx))
            .unwrap();
        cx.simulate_prompt_answer("Save");
        cx.run_until_parked();
        assert_eq!(fs::read(&p[2]).unwrap(), b"zc");
        assert!(w.update(cx, |_, _, _| ()).is_err(), "window closed");
    }

    #[gpui_kit::test]
    fn a_clean_window_closes_without_asking(cx: &mut TestAppContext) {
        let (_d, p) = files(&[("a.md", "a"), ("b.md", "b")]);
        let w = workspace(cx, p);
        let closes = w
            .update(cx, |ws, window, cx| ws.should_close(window, cx))
            .unwrap();
        assert!(closes);
        assert!(!cx.has_pending_prompt());
    }

    #[gpui_kit::test]
    fn key_bindings_install_and_dispatch(cx: &mut TestAppContext) {
        cx.update(super::bind_keys);
        let w = workspace(cx, vec![]);
        let cx = &mut gpui_kit::VisualTestContext::from_window(w.into(), cx);
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-n"
        } else {
            "ctrl-n"
        });
        cx.simulate_keystrokes("ctrl-pageup");
        let (n, active) = w.update(cx, |ws, _, _| (ws.tabs.len(), ws.active)).unwrap();
        assert_eq!((n, active), (2, 0));
    }
}
