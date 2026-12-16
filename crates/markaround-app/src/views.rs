//! Views of one Document, for split panes: each pane showing a Document
//! has its own caret, selection, scroll position, View Mode and Focus mode,
//! while the Document itself (its Buffer, undo history, Dirty state, journal
//! and block index) stays one per file.
//!
//! The Editor holds the state of one view, the resident one, in its own
//! fields, so every editing path works on it unchanged. The other views wait
//! as `ViewSlot`s and are swapped in for as long as they are drawn or get a
//! pointer event (`with_view`). The resident view is the one with keyboard
//! focus: focusing a view, or clicking in it, makes it resident
//! (`make_resident`), so keys, Actions, IME and the Ribbon always act on the
//! focused view.
//!
//! A parked view keeps byte offsets of the text as it was when parked. The
//! Buffer's change log carries them through the edits made since
//! (`Buffer::map_offsets`) when it is swapped in, and everything else it
//! kept that names offsets or lines of the old text is dropped then.

use crate::live::ViewMode;
use crate::Editor;
use gpui_kit::{Context, FocusHandle, Pixels, Subscription, Window};
use std::sync::atomic::{AtomicU64, Ordering};

/// A view of a Document: unique within the process, never reused.
pub(crate) type ViewId = u64;

static NEXT_VIEW: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_view_id() -> ViewId {
    NEXT_VIEW.fetch_add(1, Ordering::Relaxed)
}

/// A view that is not resident: the Editor fields that belong to one view.
pub(crate) struct ViewSlot {
    id: ViewId,
    /// The Buffer's revision when this view was parked.
    revision: u64,
    focus_sub: Option<Subscription>,
    mode: ViewMode,
    cell_hint: Option<(usize, usize)>,
    /// This view's line geometry and what it was built for (`live.rs`).
    geometry: std::rc::Rc<crate::geometry::Geometry>,
    geometry_key: Option<crate::live::GeometryKey>,
    column: crate::wrap::Column,
    scroll_anchor: Option<crate::canvas::ScrollAnchor>,
    table_scrolls: crate::canvas::TableScrolls,
    /// This view's text column width and display scale.
    metrics: (f32, f32),
    caret: usize,
    anchor: usize,
    goal_x: Option<Pixels>,
    focus: FocusHandle,
    scroll_y: Pixels,
    follow_caret: bool,
    dragging: bool,
    drag_unit: Option<(usize, std::ops::Range<usize>)>,
    layout: Option<crate::canvas::CanvasLayout>,
    marked: Option<std::ops::Range<usize>>,
    ime_line: Option<(
        crate::preview::LineView,
        Option<Pixels>,
        crate::appearance::Appearance,
        crate::wrap::Rows,
    )>,
    format_cache: crate::ribbon::FormatCache,
    a11y_runs: Option<((u64, usize), std::rc::Rc<crate::a11y::DocumentTree>)>,
    a11y_ids: crate::a11y::RunIds,
    a11y_cell: Option<((usize, usize, usize), String)>,
    cell_sel: Option<crate::structure::CellSel>,
    pending_table: Option<crate::structure::PendingStructural>,
    table_hover: Option<usize>,
    chrome_hover: Option<(usize, crate::canvas::Chrome)>,
    code_hover: Option<(usize, crate::canvas::CodeHit)>,
    grip_drag: Option<crate::structure::GripDrag>,
    drag_cell: Option<crate::structure::DragCell>,
    focus_mode: bool,
    focus_cache: Option<(crate::live::FocusKey, Option<std::ops::Range<usize>>)>,
    a11y_notice: Option<(usize, String)>,
    drop_hint: Option<usize>,
    reveal_top: bool,
    notice_focus: Option<FocusHandle>,
    find: Option<crate::find::FindMarks>,
}

impl ViewSlot {
    /// The focus of this view's Notice's ×, once drawn.
    pub(crate) fn notice_focus(&self) -> &Option<FocusHandle> {
        &self.notice_focus
    }
}

/// Swap every per-view field between the Editor and a slot.
macro_rules! swap_view_fields {
    ($e:expr, $s:expr, [$($f:ident),* $(,)?]) => {
        $( std::mem::swap(&mut $e.$f, &mut $s.$f); )*
    };
}

impl Editor {
    /// The resident view.
    pub(crate) fn view_id(&self) -> ViewId {
        self.view
    }

    /// View `id`'s anchor and caret in the current text, without making
    /// it resident (an Agent asking where the user is must not move
    /// anything). `None` if this Document has no such view.
    pub(crate) fn view_selection(&self, id: ViewId) -> Option<(usize, usize)> {
        if id == self.view {
            return Some((self.anchor, self.caret));
        }
        let s = self.parked.iter().find(|s| s.id == id)?;
        let mut o = [s.anchor, s.caret];
        if self.buffer.map_offsets(s.revision, &mut o) {
            Some((o[0], o[1]))
        } else {
            // As `bring_in` does: only the caret is near where it was.
            Some((o[1], o[1]))
        }
    }

    /// Parked view `id` shows Find Bar matches (`find.rs`).
    pub(crate) fn parked_find(&self, id: ViewId) -> bool {
        self.parked.iter().any(|s| s.id == id && s.find.is_some())
    }

    /// How many views show this Document.
    pub(crate) fn view_count(&self) -> usize {
        1 + self.parked.len()
    }

    /// Some view draws the Document rendered, from the block index.
    pub(crate) fn any_view_rendered(&self) -> bool {
        self.live.mode.rendered() || self.parked.iter().any(|s| s.mode.rendered())
    }

    /// Some view holds a Structural Table Edit while "Drop hidden cells?"
    /// asks about it; any edit before the answer would drop it unseen.
    pub(crate) fn any_view_asks_about_a_table(&self) -> bool {
        let r = self.buffer.revision();
        std::iter::once(&self.pending_table)
            .chain(self.parked.iter().map(|s| &s.pending_table))
            .any(|p| p.as_ref().is_some_and(|p| p.current_at(r)))
    }

    /// Drop every view's painted layout: something the whole Document
    /// draws with changed (remote image consent, the Folder), not its text.
    pub(crate) fn drop_layouts(&mut self) {
        self.layout = None;
        for s in &mut self.parked {
            s.layout = None;
        }
    }

    /// Every view to Source Mode, its painted layout dropped: the
    /// Document became read-only, Not UTF-8 text, which is only shown raw.
    pub(crate) fn source_mode_in_every_view(&mut self) {
        self.live.mode = ViewMode::Source;
        for s in &mut self.parked {
            s.mode = ViewMode::Source;
        }
        self.drop_layouts();
    }

    /// Every view in Source Mode to Live Preview, the resident one as
    /// `set_view_mode` does: the Document is writable again, and Source
    /// Mode was forced on it while it was read-only.
    pub(crate) fn live_mode_in_every_source_view(&mut self) {
        if self.live.mode == ViewMode::Source {
            self.set_view_mode(ViewMode::Live);
        }
        for s in &mut self.parked {
            if s.mode == ViewMode::Source {
                s.mode = ViewMode::Live;
                s.layout = None;
            }
        }
    }

    /// Exchange the resident view's fields with `s`'s.
    fn exchange(&mut self, s: &mut ViewSlot) {
        swap_view_fields!(
            self,
            s,
            [
                caret,
                anchor,
                goal_x,
                column,
                scroll_anchor,
                table_scrolls,
                focus,
                scroll_y,
                follow_caret,
                dragging,
                drag_unit,
                layout,
                marked,
                ime_line,
                format_cache,
                a11y_runs,
                a11y_ids,
                a11y_cell,
                cell_sel,
                pending_table,
                table_hover,
                chrome_hover,
                code_hover,
                grip_drag,
                drag_cell,
                focus_mode,
                focus_cache,
                a11y_notice,
                drop_hint,
                reveal_top,
                notice_focus,
                find,
            ]
        );
        std::mem::swap(&mut self.view, &mut s.id);
        std::mem::swap(&mut self.view_focus_sub, &mut s.focus_sub);
        std::mem::swap(&mut self.live.mode, &mut s.mode);
        std::mem::swap(&mut self.live.cell_hint, &mut s.cell_hint);
        std::mem::swap(&mut self.live.geometry, &mut s.geometry);
        std::mem::swap(&mut self.live.geometry_key, &mut s.geometry_key);
        std::mem::swap(&mut self.images.metrics, &mut s.metrics);
    }

    /// Make parked view `i` resident and park the resident view in its
    /// place, bringing the incoming view up to date with the text. The
    /// outgoing view stays among the parked ones meanwhile, where
    /// `any_view_rendered` sees it.
    fn bring_in(&mut self, i: usize) {
        let mut parked = std::mem::take(&mut self.parked);
        if let Some(s) = parked.get_mut(i) {
            let since = s.revision;
            self.exchange(s);
            s.revision = self.buffer.revision();
            self.parked = parked;
            self.rebase(since);
        } else {
            self.parked = parked;
        }
    }

    /// The text changed since `since`, while this view was parked: carry
    /// its caret and selection through the changes, and drop what named
    /// offsets or lines of the old text.
    fn rebase(&mut self, since: u64) {
        if since == self.buffer.revision() {
            return;
        }
        let mut o = [self.caret, self.anchor];
        if self.buffer.map_offsets(since, &mut o) {
            [self.caret, self.anchor] = o;
        } else {
            // The changes are no longer known (too many, or the Buffer was
            // replaced): the clamped caret is only near where it was, and
            // a selection from it would name text the user never chose.
            [self.caret, self.anchor] = [o[0], o[0]];
        }
        self.goal_x = None;
        self.marked = None;
        self.ime_line = None;
        self.layout = None;
        self.format_cache = Default::default();
        self.dragging = false;
        self.drag_unit = None;
        self.drop_table_ui();
        self.live.cell_hint = None;
        self.a11y_notice = None;
        self.drop_hint = None;
        // The text may have moved a lone caret onto a grid table's delimiter
        // row or a pipe, where typing would break the table.
        self.settle_in_cell();
    }

    /// Run `f` on view `id`, resident for the call only. None if this
    /// Document has no such view.
    pub(crate) fn with_view<R>(&mut self, id: ViewId, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let known = id == self.view || self.parked.iter().any(|s| s.id == id);
        known.then(|| self.in_view(id, f))
    }

    /// Run `f` on view `id`, resident for the call only; on the resident
    /// view if this Document has no such view. Only for drawing a view
    /// this frame's render found (`with_view`): an event handler kept from
    /// an earlier frame uses `with_view`, so a view closed since does not
    /// act on another.
    pub(crate) fn in_view<R>(&mut self, id: ViewId, f: impl FnOnce(&mut Self) -> R) -> R {
        let Some(i) = self.parked.iter().position(|s| s.id == id) else {
            return f(self);
        };
        let resident = self.view;
        self.bring_in(i);
        let r = f(self);
        if let Some(j) = self.parked.iter().position(|s| s.id == resident) {
            self.bring_in(j);
        }
        r
    }

    /// Make view `id` the resident one: it has, or is getting, keyboard
    /// focus. The view it replaces keeps its IME composition as typed.
    /// False if this Document has no such view.
    pub(crate) fn make_resident(&mut self, id: ViewId) -> bool {
        if id == self.view {
            return true;
        }
        let Some(i) = self.parked.iter().position(|s| s.id == id) else {
            return false;
        };
        // The view it replaces stops any drag: its mouse-up may never come.
        self.end_composition();
        self.dragging = false;
        self.drag_unit = None;
        self.grip_drag = None;
        self.drag_cell = None;
        self.bring_in(i);
        true
    }

    /// Open another view of this Document, starting where the resident
    /// one is: same caret, selection, scroll position and View Mode. It
    /// becomes resident when it gets focus.
    pub(crate) fn add_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> ViewId {
        let id = next_view_id();
        // A tab stop, as the first view's is (`Editor::open`).
        let focus = cx.focus_handle().tab_stop(true);
        let focus_sub = Some(Self::follow_focus(id, &focus, window, cx));
        self.parked.push(ViewSlot {
            id,
            revision: self.buffer.revision(),
            focus_sub,
            mode: self.live.mode,
            cell_hint: None,
            geometry: self.live.geometry.clone(),
            geometry_key: None,
            column: self.column,
            scroll_anchor: None,
            table_scrolls: Default::default(),
            metrics: self.images.metrics,
            caret: self.caret,
            anchor: self.anchor,
            goal_x: None,
            focus,
            scroll_y: self.scroll_y,
            follow_caret: false,
            dragging: false,
            drag_unit: None,
            layout: None,
            marked: None,
            ime_line: None,
            format_cache: Default::default(),
            a11y_runs: None,
            a11y_ids: Default::default(),
            a11y_cell: None,
            cell_sel: None,
            pending_table: None,
            table_hover: None,
            chrome_hover: None,
            code_hover: None,
            grip_drag: None,
            drag_cell: None,
            focus_mode: self.focus_mode,
            focus_cache: None,
            a11y_notice: None,
            drop_hint: None,
            reveal_top: false,
            notice_focus: None,
            find: None,
        });
        id
    }

    /// Close view `id`. The last view is never closed this way: closing
    /// the Document is (`request_close`). False if it was not closed.
    pub(crate) fn remove_view(&mut self, id: ViewId) -> bool {
        if self.parked.is_empty() {
            return false;
        }
        if id == self.view {
            let other = self.parked[0].id;
            self.make_resident(other);
        }
        let before = self.parked.len();
        self.parked.retain(|s| s.id != id);
        self.table_bar_drag = self.table_bar_drag.filter(|d| d.view != id);
        self.parked.len() != before
    }

    /// Make the resident view's focus handle make it resident again when
    /// it gets focus by any path (Tab, assistive technology).
    pub(crate) fn follow_resident_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.focus.clone();
        self.view_focus_sub = Some(Self::follow_focus(self.view, &focus, window, cx));
    }

    fn follow_focus(
        id: ViewId,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.on_focus(focus, window, move |e, _, cx| {
            if e.view != id && e.make_resident(id) {
                cx.notify();
            }
        })
    }

    /// The focus handle of view `id`.
    pub(crate) fn focus_of(&self, id: ViewId) -> Option<FocusHandle> {
        if id == self.view {
            return Some(self.focus.clone());
        }
        self.parked
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.focus.clone())
    }
}
