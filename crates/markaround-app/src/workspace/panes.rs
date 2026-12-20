//! Split panes (PRD 4.5, View tab): the editor area of a window shows one
//! pane, or two side by side or one above the other. Each pane has its own
//! tabs and active tab. A Document open in both panes is one Editor with a
//! view in each (`views.rs`): one Buffer, undo history and Dirty state,
//! with each pane's caret, selection, scroll position and View Mode its own.
//!
//! The Workspace's `tabs` and `active` are always the focused pane's, so
//! every command that acts on "the tab" (Quick Switcher, Open, Close Tab,
//! the Ribbon) acts on the focused pane. The other pane waits in `other`;
//! focusing it swaps the two.
//!
//! Closing a tab whose Document is also open in the other pane closes only
//! that view, without asking: the Document stays open. Closing the last
//! view of a Dirty Document asks "Save changes?" as before. A pane left
//! without tabs closes, and the window returns to one pane. While a tab
//! asks, the panes are not split, joined or rearranged.

use super::{Tab, Workspace};
use crate::views::ViewId;
use crate::Editor;
use gpui_kit::*;

actions!(
    markaround,
    [
        SplitRight,
        SplitDown,
        CloseSplit,
        FocusOtherPane,
        MoveTabToOtherPane
    ]
);

pub(crate) fn bind_keys(cx: &mut App) {
    // As the View tab's other commands: Cmd/Ctrl+Alt+Shift and a letter,
    // which stays clear of the desktop's own Ctrl+Alt shortcuts. Close Split
    // is W, as Close Tab is: with Q, macOS logs the user out at once (#130).
    let mac = cfg!(target_os = "macos");
    let k = |m: &'static str, o: &'static str| if mac { m } else { o };
    let ctx = Some("Workspace");
    cx.bind_keys([
        KeyBinding::new(k("cmd-alt-shift-s", "ctrl-alt-shift-s"), SplitRight, ctx),
        KeyBinding::new(k("cmd-alt-shift-u", "ctrl-alt-shift-u"), SplitDown, ctx),
        KeyBinding::new(k("cmd-alt-shift-w", "ctrl-alt-shift-w"), CloseSplit, ctx),
        KeyBinding::new(
            k("cmd-alt-shift-p", "ctrl-alt-shift-p"),
            FocusOtherPane,
            ctx,
        ),
        KeyBinding::new(
            k("cmd-alt-shift-v", "ctrl-alt-shift-v"),
            MoveTabToOtherPane,
            ctx,
        ),
    ]);
}

/// How two panes share the editor area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SplitAxis {
    /// Side by side, with a vertical divider.
    Right,
    /// One above the other.
    Down,
}

/// A pane's tabs and its active tab.
pub(super) struct Pane {
    pub(super) tabs: Vec<Tab>,
    pub(super) active: usize,
    /// Its Find Bar, once opened (`find_bar.rs`).
    pub(super) find: Option<Entity<crate::find_bar::FindBar>>,
}

/// One view of a Document, drawn as an element of its own so the same
/// Editor can be drawn in two panes.
pub(crate) struct PaneView {
    editor: Entity<Editor>,
    view: ViewId,
    /// This is the focused pane's view: it names the window.
    pub(crate) titled: bool,
    _observe: Subscription,
}

impl PaneView {
    pub(crate) fn new(editor: Entity<Editor>, view: ViewId, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&editor, |_, _, cx| cx.notify());
        Self {
            editor,
            view,
            titled: true,
            _observe: observe,
        }
    }
}

impl Render for PaneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (view, titled) = (self.view, self.titled);
        self.editor
            .update(cx, |e, cx| {
                e.with_view(view, |e| e.render_view(titled, window, cx))
            })
            // Closed while this frame was being built.
            .unwrap_or_else(|| div().into_any_element())
    }
}

impl Workspace {
    /// The tabs of both panes, the focused pane's first.
    pub(super) fn all_tabs(&self) -> impl Iterator<Item = &Tab> {
        self.tabs
            .iter()
            .chain(self.other.iter().flat_map(|p| p.tabs.iter()))
    }

    /// The window shows two panes.
    pub(crate) fn is_split(&self) -> bool {
        self.other.is_some()
    }

    /// Make the other pane the focused one, without moving keyboard focus.
    fn swap_panes(&mut self) {
        if let Some(other) = self.other.as_mut() {
            std::mem::swap(&mut self.tabs, &mut other.tabs);
            std::mem::swap(&mut self.active, &mut other.active);
            std::mem::swap(&mut self.find, &mut other.find);
            self.second_focused = !self.second_focused;
        }
    }

    /// Focus the first or the second pane, and its active tab.
    pub(crate) fn focus_pane(&mut self, second: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_split() && second != self.second_focused {
            self.swap_panes();
            if !self.tabs.is_empty() {
                self.activate(self.active, window, cx);
            }
            cx.notify();
        }
    }

    /// Focus the first or the second pane for a click in its Find Bar:
    /// the keyboard goes to the bar (the field clicked takes it from
    /// there), never to the pane's Document.
    pub(super) fn focus_pane_bar(
        &mut self,
        second: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !(self.is_split() && second != self.second_focused) {
            return;
        }
        self.swap_panes();
        if let Some(bar) = &self.find {
            let f = bar.read(cx).focus_handle(cx);
            if !f.contains_focused(window, cx) {
                window.focus(&f, cx);
            }
        }
        if let Some(t) = self.tabs.get(self.active) {
            let view = t.view;
            t.editor.update(cx, |e, cx| {
                if e.view_id() != view && e.make_resident(view) {
                    cx.notify();
                }
            });
        }
        cx.notify();
    }

    /// Keyboard focus moved into the other pane by a path the Workspace
    /// did not take (a click on its text or in its Find Bar, Tab,
    /// assistive technology): it becomes the focused pane.
    pub(super) fn follow_focus(&mut self, window: &Window, cx: &App) {
        let Some(other) = self.other.as_ref() else {
            return;
        };
        let focused =
            |tabs: &[Tab], active: usize, bar: Option<&Entity<crate::find_bar::FindBar>>| {
                let in_view = tabs.get(active).is_some_and(|t| {
                    t.editor
                        .read(cx)
                        .focus_of(t.view)
                        .is_some_and(|f| f.contains_focused(window, cx))
                });
                in_view
                    || bar.is_some_and(|b| {
                        let b = b.read(cx);
                        b.is_open() && b.focus_handle(cx).contains_focused(window, cx)
                    })
            };
        if focused(&other.tabs, other.active, other.find.as_ref())
            && !focused(&self.tabs, self.active, self.find.as_ref())
        {
            self.swap_panes();
        }
    }

    /// Bring the panes and the resident view in line with keyboard focus
    /// now. GPUI reports a focus change (Tab, assistive technology) only
    /// when it next draws, so an Action or click before that frame would
    /// otherwise act on the pane focus has left.
    pub(super) fn sync_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.second_focused;
        self.follow_focus(window, cx);
        let mut changed = was != self.second_focused;
        if let Some(t) = self.tabs.get(self.active) {
            let view = t.view;
            changed |= t.editor.update(cx, |e, cx| {
                let focused = e
                    .focus_of(view)
                    .is_some_and(|f| f.contains_focused(window, cx));
                let moved = focused && e.view_id() != view && e.make_resident(view);
                if moved {
                    cx.notify();
                }
                moved
            });
        }
        if changed {
            // The Ribbon follows the focused pane's Document, after this
            // event: a command it runs may be what got here.
            let ribbon = self.ribbon.clone();
            cx.defer_in(window, move |ws, window, cx| {
                crate::ribbon::Ribbon::follow(&ribbon, ws.active_editor(), window, cx);
            });
        }
    }

    /// The handler of a Workspace Action, run on the pane keyboard focus
    /// is in (`sync_focus`).
    pub(super) fn act<A: Action>(
        cx: &mut Context<Self>,
        f: impl Fn(&mut Self, &A, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl Fn(&A, &mut Window, &mut App) + 'static {
        let me = cx.entity().downgrade();
        move |a: &A, window: &mut Window, cx: &mut App| {
            let _ = me.update(cx, |ws, cx| {
                ws.sync_focus(window, cx);
                f(ws, a, window, cx)
            });
        }
    }

    /// Split the editor area (`axis`), opening the active Document in the
    /// new pane, which gets focus. Already split: the panes turn to `axis`.
    pub(crate) fn split(&mut self, axis: SplitAxis, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        if self.prompting.is_some() {
            return;
        }
        self.split_axis = axis;
        if self.is_split() {
            cx.notify();
            return;
        }
        let Some(editor) = self.active_editor().cloned() else {
            return;
        };
        let view = editor.update(cx, |e, cx| e.add_view(window, cx));
        let tab = self.new_tab(editor, view, window, cx);
        let first = std::mem::take(&mut self.tabs);
        self.other = Some(Pane {
            tabs: first,
            active: self.active,
            find: self.find.take(),
        });
        self.tabs = vec![tab];
        self.active = 0;
        self.second_focused = true;
        self.activate(0, window, cx);
    }

    /// Back to one pane: the other pane's tabs join the focused one's,
    /// after them. A Document open in both keeps the focused pane's view.
    pub(crate) fn close_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        if self.prompting.is_some() {
            return;
        }
        let Some(other) = self.other.take() else {
            return;
        };
        self.second_focused = false;
        for t in other.tabs {
            if self.tabs.iter().any(|x| x.editor == t.editor) {
                t.editor.update(cx, |e, _| e.remove_view(t.view));
            } else {
                self.tabs.push(t);
            }
        }
        if !self.tabs.is_empty() {
            self.activate(self.active.min(self.tabs.len() - 1), window, cx);
        }
        cx.notify();
    }

    /// Move the active tab to the other pane, which gets focus. Without a
    /// split, the tab moves to a new pane on the right; a lone tab stays.
    pub(crate) fn move_tab_to_other_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_overlay(window, cx);
        if self.prompting.is_some() {
            return;
        }
        if self.active >= self.tabs.len() || (!self.is_split() && self.tabs.len() < 2) {
            return;
        }
        let tab = self.tabs.remove(self.active);
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        if self.other.is_none() {
            self.split_axis = SplitAxis::Right;
            self.other = Some(Pane {
                tabs: vec![],
                active: 0,
                find: None,
            });
        }
        self.swap_panes();
        match self.tabs.iter().position(|t| t.editor == tab.editor) {
            Some(i) => {
                // Already open there: that view stays, this one goes.
                tab.editor.update(cx, |e, _| e.remove_view(tab.view));
                self.active = i;
            }
            None => {
                self.tabs.push(tab);
                self.active = self.tabs.len() - 1;
            }
        }
        self.drop_empty_pane();
        self.activate(self.active, window, cx);
    }

    /// A pane left with no tabs closes: the window shows one pane again.
    pub(super) fn drop_empty_pane(&mut self) {
        if self.other.as_ref().is_some_and(|p| p.tabs.is_empty()) {
            self.other = None;
        } else if self.tabs.is_empty() {
            if let Some(p) = self.other.take() {
                self.tabs = p.tabs;
                self.active = p.active;
                self.find = p.find;
            }
        }
        if self.other.is_none() {
            self.second_focused = false;
        }
    }

    /// Bring forward the tab holding Editor `id`, in the focused pane if
    /// it has one, else in the other. False if neither does.
    pub(crate) fn show_editor(
        &mut self,
        id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.index_of(id).is_none() {
            let there = self
                .other
                .as_ref()
                .is_some_and(|p| p.tabs.iter().any(|t| t.id == id));
            if !there {
                return false;
            }
            self.focus_pane(!self.second_focused, window, cx);
        }
        match self.index_of(id) {
            Some(i) => {
                self.activate(i, window, cx);
                true
            }
            None => false,
        }
    }

    /// Focus the pane showing view `on.1` of Editor `on.0`, if the other
    /// pane does.
    pub(crate) fn focus_pane_of(
        &mut self,
        on: (EntityId, ViewId),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let there = self
            .other
            .as_ref()
            .is_some_and(|p| p.tabs.iter().any(|t| (t.id, t.view) == on));
        if there {
            self.focus_pane(!self.second_focused, window, cx);
        }
    }

    /// Open the Markdown files among `paths`, dropped from the OS, as tabs:
    /// in the first or the `second` pane if dropped on one, else in the
    /// focused pane. Other files dropped outside a Document are ignored.
    pub(crate) fn open_dropped(
        &mut self,
        second: Option<bool>,
        paths: &[std::path::PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let docs: Vec<_> = paths
            .iter()
            .filter(|p| markaround_search::index::is_markdown(p) && p.is_file())
            .collect();
        if docs.is_empty() {
            return;
        }
        if let Some(second) = second {
            self.focus_pane(second, window, cx);
        }
        for p in docs {
            self.open_path(p.clone(), window, cx);
        }
    }

    /// Editor `id` has a tab in either pane.
    pub(crate) fn has_editor(&self, id: EntityId) -> bool {
        self.all_tabs().any(|t| t.id == id)
    }
}
