//! Opening, switching and closing tabs, and the tab strip.
//!
//! Closing a tab asks its Editor (`request_close`), which answers with a
//! `CloseEvent`. Closing the window asks each Dirty tab in turn and stops at
//! the first one the user keeps; closing the last tab closes the window.
//! Only one tab asks at a time: other close requests wait for its answer.

use super::*;
use markaround_text::journal::Journal;

fn header(e: &Editor) -> (String, bool) {
    (e.file_name(), e.buffer.is_dirty())
}

impl Workspace {
    /// Open `path` in a tab, or switch to the tab that already has it.
    pub(crate) fn open_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        let key = canonical_path(&path);
        if let Some(i) = self.tabs.iter().position(|t| t.key.as_ref() == Some(&key)) {
            self.activate(i, window, cx);
            return;
        }
        // Open in the other pane: a view of it opens in this one too.
        let there = self.other.as_ref().and_then(|p| {
            p.tabs
                .iter()
                .find(|t| t.key.as_ref() == Some(&key))
                .map(|t| t.editor.clone())
        });
        if let Some(editor) = there {
            self.add_view_tab(editor, window, cx);
            return;
        }
        // Open in another window: show it there. A second Editor would share
        // the file and its recovery journal.
        if let Some(id) = crate::lifecycle::editor_for(&path, cx) {
            if self.show_elsewhere(id, cx) {
                return;
            }
        }
        // A lone untitled tab nobody typed in gives way to the opened file.
        if self.is_pristine(cx) {
            self.tabs.clear();
        }
        crate::recent::note(&path, false, cx);
        self.add_tab(Some(path), window, cx);
    }

    /// Nothing here but one untitled tab nobody typed in: a file opened
    /// into this window replaces it.
    /// Not while an Open dialog is up: its answer is still coming here.
    pub(crate) fn is_pristine(&self, cx: &App) -> bool {
        !self.opening && !self.is_split() && self.tabs.len() == 1 && {
            let e = self.tabs[0].editor.read(cx);
            e.path.is_none()
                && e.buffer.len_bytes() == 0
                && !e.buffer.is_dirty()
                && !e.saving_as
                && !e.closing
                && e.images_pending == 0
                // Such as where work that can't come back was kept.
                && e.status.get().is_none()
        }
    }

    /// Bring forward the window and tab holding Editor `id`, if another
    /// window has it.
    pub(super) fn show_elsewhere(&self, id: EntityId, cx: &mut Context<Self>) -> bool {
        let me = cx.entity_id();
        if !all(cx)
            .iter()
            .any(|(_, ws)| ws.entity_id() != me && ws.read(cx).has_editor(id))
        {
            return false;
        }
        // Another window can't be updated from inside this one's update.
        cx.defer(move |cx| {
            reveal(id, cx);
        });
        true
    }

    pub(super) fn add_tab(
        &mut self,
        path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_editor(|focus| Editor::open(path, focus), window, cx);
    }

    /// Open the Document, of the file `path` or Untitled, whose unsaved work
    /// an earlier launch left in `journal`.
    pub(crate) fn reopen(
        &mut self,
        path: Option<PathBuf>,
        journal: Journal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_pristine(cx) {
            self.tabs.clear();
        }
        self.add_editor(|focus| Editor::reopen(path, journal, focus), window, cx);
    }

    fn add_editor(
        &mut self,
        open: impl FnOnce(FocusHandle) -> Editor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self.folder_root().map(Path::to_path_buf);
        let editor = cx.new(|cx| {
            let mut e = open(cx.focus_handle());
            // For remote image consent "always for this Folder".
            e.images.folder = folder;
            e.watch(window, cx);
            e
        });
        let view = editor.read(cx).view_id();
        let tab = self.new_tab(editor, view, window, cx);
        self.tabs.push(tab);
        self.activate(self.tabs.len() - 1, window, cx);
    }

    /// Open another view of `editor`, whose Document the other pane shows,
    /// as a tab in the focused pane.
    fn add_view_tab(
        &mut self,
        editor: Entity<Editor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = editor.update(cx, |e, cx| e.add_view(window, cx));
        let tab = self.new_tab(editor, view, window, cx);
        self.tabs.push(tab);
        self.activate(self.tabs.len() - 1, window, cx);
    }

    /// A tab showing `view` of `editor`.
    pub(super) fn new_tab(
        &mut self,
        editor: Entity<Editor>,
        view: crate::views::ViewId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let closed = cx.subscribe_in(&editor, window, |ws, editor, ev, window, cx| {
            ws.on_close_event(editor, *ev, window, cx)
        });
        // Redraw the tab strip only when a tab's name or Dirty state changes,
        // not on every keystroke or scroll.
        let changed = cx.observe(&editor, |ws, editor, cx| {
            let e = editor.read(cx);
            let new = header(e);
            let path = e.path.clone();
            let other = ws.other.iter_mut().flat_map(|p| p.tabs.iter_mut());
            for t in ws.tabs.iter_mut().chain(other) {
                if t.editor != editor {
                    continue;
                }
                if t.path != path {
                    // Save As: a new file, maybe with the same name.
                    t.key = path.as_deref().map(canonical_path);
                    t.path = path.clone();
                    cx.notify();
                }
                if t.header != new {
                    t.header = new.clone();
                    cx.notify();
                }
            }
        });
        let e = editor.read(cx);
        let (id, head, path) = (editor.entity_id(), header(e), e.path.clone());
        let key = path.as_deref().map(canonical_path);
        let pane = cx.new(|cx| PaneView::new(editor.clone(), view, cx));
        Tab {
            editor,
            id,
            view,
            pane,
            header: head,
            path,
            key,
            _subscriptions: [closed, changed],
        }
    }

    pub(super) fn activate(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        let Some(tab) = self.tabs.get(i) else {
            return;
        };
        self.active = i;
        // The tab's view becomes the one keys and the Ribbon act on.
        let view = tab.view;
        let focus = tab.editor.update(cx, |e, cx| {
            if e.view_id() != view {
                e.make_resident(view);
                // The Ribbon follows the view's caret and focus.
                cx.notify();
            }
            e.view.focus.clone()
        });
        focus.focus(window, cx);
        if let Some(key) = tab.key.clone() {
            self.note_recent(key);
        }
        cx.notify();
    }

    pub(super) fn cycle(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len() as isize;
        if n > 0 {
            let i = (self.active as isize + by).rem_euclid(n) as usize;
            self.activate(i, window, cx);
        }
    }

    pub(super) fn index_of(&self, id: EntityId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    pub(crate) fn close_tab(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.get(i).map(|t| t.id) {
            self.close_tab_id(id, window, cx);
        }
    }

    /// Close a tab of the focused pane by its Editor's id, so a click meant
    /// for one tab can never close another that has moved into its place.
    /// If the other pane shows the Document too, only this view of it
    /// closes, without asking. Ignored while another tab is asking "Save
    /// changes?".
    pub(super) fn close_tab_id(
        &mut self,
        id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_overlay(window, cx);
        if self.prompting.is_some() {
            return;
        }
        let Some(i) = self.index_of(id) else {
            return;
        };
        let t = &self.tabs[i];
        let (editor, view) = (t.editor.clone(), t.view);
        if editor.update(cx, |e, _| e.view_count() > 1 && e.remove_view(view)) {
            self.tabs.remove(i);
            self.after_tab_removed(i, window, cx);
            return;
        }
        self.close_document(id, window, cx);
    }

    /// A tab's close button in the first or `second` pane was clicked:
    /// focus that pane and close the tab. Ignored while a tab is asking
    /// "Save changes?", so the panes stay as they are until it is answered.
    pub(super) fn close_from_strip(
        &mut self,
        second: bool,
        id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prompting.is_some() {
            return;
        }
        self.focus_pane(second, window, cx);
        self.close_tab_id(id, window, cx);
    }

    /// Close Editor `id`'s Document, asking first if it is Dirty; every
    /// tab showing it goes once it closes. Ignored while another tab is
    /// asking "Save changes?".
    fn close_document(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompting.is_some() || !self.has_editor(id) {
            return;
        }
        if self.index_of(id).is_none() {
            self.focus_pane(!self.second_focused, window, cx);
        }
        let Some(i) = self.index_of(id) else {
            return;
        };
        let editor = self.tabs[i].editor.clone();
        // Show a Dirty tab before asking about it; a clean one just goes.
        if editor.read(cx).buffer.is_dirty() {
            self.prompting = Some(id);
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
        let id = editor.entity_id();
        let was_asking = self.prompting == Some(id);
        if was_asking {
            self.prompting = None;
        }
        match ev {
            CloseEvent::Kept => {
                if was_asking {
                    if self.closing_window {
                        quit::cancel(cx);
                    }
                    self.closing_window = false;
                }
            }
            CloseEvent::Closed => {
                // Its tab in the other pane goes too.
                if let Some(p) = self.other.as_mut() {
                    if let Some(j) = p.tabs.iter().position(|t| t.id == id) {
                        p.tabs.remove(j);
                        if p.active > j {
                            p.active -= 1;
                        }
                        p.active = p.active.min(p.tabs.len().saturating_sub(1));
                    }
                }
                match self.index_of(id) {
                    Some(i) => {
                        self.tabs.remove(i);
                        self.after_tab_removed(i, window, cx);
                    }
                    // Its only tab was in the other pane (the panes were
                    // swapped while it asked).
                    None => {
                        self.drop_empty_pane();
                        cx.notify();
                    }
                }
                if self.closing_window && was_asking && !self.tabs.is_empty() {
                    self.close_next_dirty(window, cx);
                }
            }
        }
    }

    /// Tab `i` of the focused pane was removed: show its neighbour, or close
    /// the pane if it was the last, or the window if nothing is left.
    fn after_tab_removed(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        // An emptied pane closes; if it was the focused one, the other
        // takes its place.
        let emptied = self.tabs.is_empty();
        self.drop_empty_pane();
        if self.tabs.is_empty() {
            // A Folder window stays open on its tree.
            if self.folder.is_some() && !self.closing_window {
                self.active = 0;
                self.focus.focus(window, cx);
                cx.notify();
            } else {
                window.remove_window();
            }
            return;
        }
        let next = if emptied {
            self.active
        } else if self.active > i {
            self.active - 1
        } else {
            self.active.min(self.tabs.len() - 1)
        };
        self.activate(next, window, cx);
    }

    /// The window wants to close. With Dirty tabs, ask each in turn and close
    /// the window once none are left; until then it stays open.
    pub(crate) fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.is_dirty(cx) {
            return true;
        }
        if self.prompting.is_some() {
            // A tab is already asking: carry on to the others once it's
            // answered, unless the user keeps it.
            self.closing_window = true;
        } else if !self.closing_window {
            self.closing_window = true;
            self.close_next_dirty(window, cx);
        }
        false
    }

    /// The window is closing, perhaps once its Dirty tabs have been asked.
    pub(crate) fn is_closing(&self) -> bool {
        self.closing_window
    }

    /// Whether any tab is Dirty.
    pub(super) fn is_dirty(&self, cx: &App) -> bool {
        self.all_tabs().any(|t| t.editor.read(cx).buffer.is_dirty())
    }

    fn close_next_dirty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dirty = self
            .all_tabs()
            .find(|t| t.editor.read(cx).buffer.is_dirty())
            .map(|t| t.id);
        match dirty {
            Some(id) => self.close_document(id, window, cx),
            None => window.remove_window(),
        }
    }

    /// The tabs of the first or the `second` pane.
    pub(super) fn pane_tabs(&self, second: bool) -> (&[Tab], usize) {
        match &self.other {
            Some(p) if second != self.second_focused => (&p.tabs, p.active),
            _ => (&self.tabs, self.active),
        }
    }

    /// The tab strip of the first or the `second` pane. A click on a tab
    /// of the other pane focuses that pane too.
    pub(super) fn tab_strip(&self, second: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let (tabs, current) = self.pane_tabs(second);
        let tabs = tabs.iter().enumerate().map(|(i, t)| {
            let (name, dirty) = t.header.clone();
            let active = i == current;
            let id = t.id;
            let key = id.as_u64() as usize;
            // Assistive technology's Click lands on an element's centre,
            // which on a short tab name is the close button: each gets its
            // own handler instead (found by the Neon review).
            let (me, me2) = (cx.entity().downgrade(), cx.entity().downgrade());
            let group = SharedString::from(format!("tab-{second}-{key}"));
            div()
                .id(("tab", key))
                .group(group.clone())
                .debug_selector({
                    let name = name.clone();
                    move || format!("tab-{name}")
                })
                .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                    let _ = me.update(cx, |ws, cx| {
                        ws.focus_pane(second, window, cx);
                        if let Some(i) = ws.index_of(id) {
                            ws.activate(i, window, cx)
                        }
                    });
                })
                .role(Role::Tab)
                .aria_selected(active)
                .aria_label(if dirty {
                    format!("{name}, unsaved changes")
                } else {
                    name.to_string()
                })
                .flex()
                .items_center()
                .gap_1()
                .px_3()
                .py_1()
                .border_r_1()
                .border_color(crate::appearance::current().border)
                .bg(if active {
                    crate::appearance::current().background
                } else {
                    crate::appearance::current().surface_hover
                })
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .cursor_pointer()
                .on_click(cx.listener(move |ws, _, window, cx| {
                    ws.focus_pane(second, window, cx);
                    if let Some(i) = ws.index_of(id) {
                        ws.activate(i, window, cx)
                    }
                }))
                // A middle click closes the tab, as its × does.
                .on_aux_click(cx.listener(move |ws, ev: &ClickEvent, window, cx| {
                    if ev.is_middle_click() {
                        ws.close_from_strip(second, id, window, cx)
                    }
                }))
                .child(name.clone())
                .child(
                    div()
                        .id(("close", key))
                        .role(Role::Button)
                        .aria_label(format!("Close {name}"))
                        .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                            let _ = me2
                                .update(cx, |ws, cx| ws.close_from_strip(second, id, window, cx));
                        })
                        .w(px(14.))
                        .text_color(crate::appearance::current().muted)
                        .cursor_pointer()
                        // The Dirty dot sits where the close button is, as
                        // in most editors, and gives way to it under the
                        // pointer; both close the tab.
                        .relative()
                        .when(dirty, |d| {
                            d.child(
                                div()
                                    .group_hover(group.clone(), |s| s.invisible())
                                    .child("●"),
                            )
                        })
                        .child(
                            div()
                                .when(dirty, |d| {
                                    d.absolute()
                                        .inset_0()
                                        .invisible()
                                        .group_hover(group, |s| s.visible())
                                })
                                .child("×"),
                        )
                        .on_click(cx.listener(move |ws, _, window, cx| {
                            cx.stop_propagation();
                            ws.close_from_strip(second, id, window, cx)
                        })),
                )
        });
        // After the tabs: a new Untitled Document in this pane, as New
        // File (Cmd/Ctrl+N) does in the focused one.
        let new_tab = {
            use gpui_kit::component::button::{Button, ButtonVariants as _};
            use gpui_kit::component::Sizable as _;
            Button::new(if second { "new-tab-2" } else { "new-tab" })
                .ghost()
                .xsmall()
                .icon(gpui_kit::component::Icon::new(assets::IconName::Plus))
                .accessibility_label("New Tab")
                .tooltip_with_action("New Tab", &NewFile, Some("Workspace"))
                .on_click(cx.listener(move |ws, _, window, cx| {
                    ws.focus_pane(second, window, cx);
                    ws.add_tab(None, window, cx);
                }))
        };
        div()
            .id(if second { "tabs-2" } else { "tabs" })
            .role(Role::TabList)
            .aria_label("Open Documents")
            .flex()
            .items_center()
            .overflow_x_scroll()
            .bg(crate::appearance::current().surface_hover)
            .text_size(px(12.0))
            .border_b_1()
            .border_color(crate::appearance::current().border)
            .children(tabs)
            .child(div().px_1().flex_shrink_0().child(new_tab))
    }
}
