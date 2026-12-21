//! Views of one Document, for split panes: each pane showing a Document
//! has its own caret, selection, scroll position, View Mode and Focus mode,
//! while the Document itself (its Buffer, undo history, Dirty state, journal
//! and block index) stays one per file.
//!
//! The Editor holds the `ViewState` of one view, the resident one, as
//! `Editor::view`, which every editing path works on. The other views wait
//! as `Parked` ones and are swapped in for as long as they are drawn or get a
//! pointer event (`with_view`). The resident view is the one with keyboard
//! focus: focusing a view, or clicking in it, makes it resident
//! (`make_resident`), so keys, Actions, IME and the Ribbon always act on the
//! focused view.
//!
//! A parked view keeps byte offsets of the text as it was when parked. The
//! Buffer's change log carries them through the edits made since
//! (`Buffer::map_offsets`) when it is swapped in, and everything else it
//! kept that names offsets or lines of the old text is dropped then.

use crate::geometry::Geometry;
use crate::live::ViewMode;
use crate::{
    a11y, appearance, canvas, find, live, preview, ribbon, structure, wrap, Editor, LINE_H,
};
use gpui_kit::{px, Context, FocusHandle, Pixels, Subscription, Window};
use std::ops::Range;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

/// How a code block was drawn when its width was measured: the text's
/// revision, the View Mode, and whether its syntax showed.
/// How a block's width was measured: the text's revision, the View Mode,
/// whether its source is revealed, and, for a table shown raw, which shows
/// its syntax token by token, the caret and selection within it.
pub(crate) type CodeDrawn = (u64, ViewMode, bool, Option<(usize, usize, usize)>);

/// A view of a Document: unique within the process, never reused.
pub(crate) type ViewId = u64;

static NEXT_VIEW: AtomicU64 = AtomicU64::new(1);

pub(crate) fn next_view_id() -> ViewId {
    NEXT_VIEW.fetch_add(1, Ordering::Relaxed)
}

/// Everything that belongs to one view of a Document: the Editor holds the
/// resident view's, and each parked view keeps its own.
pub(crate) struct ViewState {
    pub(crate) id: ViewId,
    /// Makes this view resident again when it gets focus.
    pub(crate) focus_sub: Option<Subscription>,
    pub(crate) mode: ViewMode,
    /// Caret byte offset, and selection anchor (== caret when no selection).
    pub(crate) caret: usize,
    pub(crate) anchor: usize,
    /// Preferred x, from the text column's left, for vertical movement.
    pub(crate) goal_x: Option<Pixels>,
    pub(crate) focus: FocusHandle,
    /// The focus of this view's Notice's ×, made when first drawn. Owned
    /// here, so it outlives the ×: the keyboard is sent back to the
    /// Document when the Notice clears while the × has it.
    pub(crate) notice_focus: Option<FocusHandle>,
    pub(crate) scroll_y: Pixels,
    pub(crate) follow_caret: bool,
    /// With `follow_caret`: scroll the caret's line to the top of the
    /// view, not just into it (a heading chosen in the Outline).
    pub(crate) reveal_top: bool,
    /// Where this view's scroll position is held (`canvas::ScrollAnchor`).
    pub(crate) scroll_anchor: Option<canvas::ScrollAnchor>,
    /// This view's text column, as last painted (`wrap::Column`).
    pub(crate) column: wrap::Column,
    /// How far this view's wide tables and code blocks are scrolled
    /// sideways.
    pub(crate) side_scrolls: canvas::SideScrolls,
    /// How wide code blocks' widest lines are (`canvas::code`): each
    /// block's lines, and how it was drawn when measured.
    pub(crate) code_widths: Vec<(CodeDrawn, Range<usize>, Pixels)>,
    pub(crate) dragging: bool,
    /// For a double- or triple-click drag: the click count and the word or
    /// line first selected, so the drag extends by whole units.
    pub(crate) drag_unit: Option<(usize, Range<usize>)>,
    pub(crate) layout: Option<canvas::CanvasLayout>,
    /// IME composition text (byte range), drawn underlined until committed.
    pub(crate) marked: Option<Range<usize>>,
    /// The last line shaped off the painted layout (IME bounds queries,
    /// which come in bursts; caret movement by rows), with its wrap width.
    pub(crate) ime_line: Option<(
        preview::LineView,
        Option<Pixels>,
        appearance::Appearance,
        wrap::Rows,
    )>,
    /// The Ribbon's flags and parsed block; dropped on edits.
    pub(crate) format_cache: ribbon::FormatCache,
    /// The window of the Document as AccessKit blocks and text runs, for
    /// the (`Buffer::revision`, first line) it was built from; kept only
    /// while assistive technology is connected.
    pub(crate) a11y_runs: Option<((u64, usize), Rc<a11y::DocumentTree>)>,
    /// The runs' node ids as last sent, for selection requests.
    pub(crate) a11y_ids: a11y::RunIds,
    /// The grid table cell the live region last named: its table's first
    /// line, row and column, and what it said.
    pub(crate) a11y_cell: Option<((usize, usize, usize), String)>,
    /// What the live region says for the app rather than the Document
    /// ("KeyTips on"), and the caret it was said at: moving the caret
    /// hands the region back to the table cell.
    pub(crate) a11y_notice: Option<(usize, String)>,
    /// A rectangular block of selected table cells (`structure.rs`).
    pub(crate) cell_sel: Option<structure::CellSel>,
    /// A Structural Table Edit waiting for the user to confirm dropping
    /// Overflow Cells.
    pub(crate) pending_table: Option<structure::PendingStructural>,
    /// The first line of the table under the pointer, whose grips and `+`
    /// buttons are shown.
    pub(crate) table_hover: Option<usize>,
    /// The grip or `+` button under the pointer, for its hover colour.
    pub(crate) chrome_hover: Option<(usize, canvas::Chrome)>,
    /// The fenced code block under the pointer, by its start, whose copy
    /// button shows; and whether the pointer is on the button.
    pub(crate) code_hover: Option<(usize, canvas::CodeHit)>,
    /// The link or footnote under the pointer: the byte it starts at, and
    /// what its tooltip says.
    pub(crate) link_hover: Option<(usize, gpui_kit::SharedString)>,
    /// A row or column grip being dragged.
    pub(crate) grip_drag: Option<structure::GripDrag>,
    /// Where a mouse drag that may select cells started.
    pub(crate) drag_cell: Option<structure::DragCell>,
    /// Where image files dragged over this view's canvas would be inserted
    /// (`attach.rs`), for the drop caret; dropped on any edit.
    pub(crate) drop_hint: Option<usize>,
    /// Focus mode: everything but the block at the caret is dimmed.
    pub(crate) focus_mode: bool,
    /// The lines Focus mode last lit, by the (revision, caret, View Mode)
    /// they were found for: painting asks every frame.
    pub(crate) focus_cache: Option<(live::FocusKey, Option<Range<usize>>)>,
    /// This view's Find Bar matches, highlighted while it is open
    /// (`find.rs`).
    pub(crate) find: Option<find::FindMarks>,
    /// The column a caret at this offset is in, when the offset alone
    /// can't say: a missing cell of a row without a closing pipe. Set by
    /// cell navigation; ignored once the caret is elsewhere, and dropped on
    /// every edit.
    pub(crate) cell_hint: Option<(usize, usize)>,
    /// What `geometry` was built from; None when it must be rebuilt.
    pub(crate) geometry_key: Option<live::GeometryKey>,
    /// This view's line geometry: panes of different widths or selections
    /// each keep theirs.
    pub(crate) geometry: Rc<Geometry>,
    /// This view's text column width and display scale, as last painted.
    pub(crate) metrics: (f32, f32),
}

impl ViewState {
    /// A view at the start of its Document.
    pub(crate) fn new(mode: ViewMode, focus: FocusHandle) -> Self {
        Self {
            id: next_view_id(),
            focus_sub: None,
            mode,
            caret: 0,
            anchor: 0,
            goal_x: None,
            focus,
            notice_focus: None,
            scroll_y: px(0.),
            follow_caret: false,
            reveal_top: false,
            scroll_anchor: None,
            column: Default::default(),
            side_scrolls: Default::default(),
            code_widths: vec![],
            dragging: false,
            drag_unit: None,
            layout: None,
            marked: None,
            ime_line: None,
            format_cache: Default::default(),
            a11y_runs: None,
            a11y_ids: Default::default(),
            a11y_cell: None,
            a11y_notice: None,
            cell_sel: None,
            pending_table: None,
            table_hover: None,
            chrome_hover: None,
            code_hover: None,
            link_hover: None,
            grip_drag: None,
            drag_cell: None,
            drop_hint: None,
            focus_mode: false,
            focus_cache: None,
            find: None,
            cell_hint: None,
            geometry_key: None,
            geometry: Rc::new(Geometry::uniform(LINE_H)),
            metrics: (600.0, 1.0),
        }
    }
}

/// A view that is not resident.
pub(crate) struct Parked {
    /// The Buffer's revision when it was parked.
    revision: u64,
    state: ViewState,
}

impl Parked {
    /// The focus of this view's Notice's ×, once drawn.
    pub(crate) fn notice_focus(&self) -> &Option<FocusHandle> {
        &self.state.notice_focus
    }
}

impl Editor {
    /// The resident view.
    pub(crate) fn view_id(&self) -> ViewId {
        self.view.id
    }

    /// View `id`'s anchor and caret in the current text, without making
    /// it resident (an Agent asking where the user is must not move
    /// anything). `None` if this Document has no such view.
    pub(crate) fn view_selection(&self, id: ViewId) -> Option<(usize, usize)> {
        if id == self.view.id {
            return Some((self.view.anchor, self.view.caret));
        }
        let s = self.parked.iter().find(|s| s.state.id == id)?;
        let mut o = [s.state.anchor, s.state.caret];
        if self.buffer.map_offsets(s.revision, &mut o) {
            Some((o[0], o[1]))
        } else {
            // As `bring_in` does: only the caret is near where it was.
            Some((o[1], o[1]))
        }
    }

    /// Parked view `id` shows Find Bar matches (`find.rs`).
    pub(crate) fn parked_find(&self, id: ViewId) -> bool {
        self.parked
            .iter()
            .any(|s| s.state.id == id && s.state.find.is_some())
    }

    /// How many views show this Document.
    pub(crate) fn view_count(&self) -> usize {
        1 + self.parked.len()
    }

    /// Some view draws the Document rendered, from the block index.
    pub(crate) fn any_view_rendered(&self) -> bool {
        self.view.mode.rendered() || self.parked.iter().any(|s| s.state.mode.rendered())
    }

    /// Some view holds a Structural Table Edit while "Drop hidden cells?"
    /// asks about it; any edit before the answer would drop it unseen.
    pub(crate) fn any_view_asks_about_a_table(&self) -> bool {
        let r = self.buffer.revision();
        std::iter::once(&self.view.pending_table)
            .chain(self.parked.iter().map(|s| &s.state.pending_table))
            .any(|p| p.as_ref().is_some_and(|p| p.current_at(r)))
    }

    /// Drop every view's painted layout: something the whole Document
    /// draws with changed (remote image consent, the Folder), not its text.
    pub(crate) fn drop_layouts(&mut self) {
        self.view.layout = None;
        for s in &mut self.parked {
            s.state.layout = None;
        }
    }

    /// Every view to Source Mode, its painted layout dropped: the
    /// Document became read-only, Not UTF-8 text, which is only shown raw.
    pub(crate) fn source_mode_in_every_view(&mut self) {
        self.view.mode = ViewMode::Source;
        for s in &mut self.parked {
            s.state.mode = ViewMode::Source;
        }
        self.drop_layouts();
    }

    /// Every view in Source Mode to Live Preview, the resident one as
    /// `set_view_mode` does: the Document is writable again, and Source
    /// Mode was forced on it while it was read-only.
    pub(crate) fn live_mode_in_every_source_view(&mut self) {
        if self.view.mode == ViewMode::Source {
            self.set_view_mode(ViewMode::Live);
        }
        for s in &mut self.parked {
            if s.state.mode == ViewMode::Source {
                s.state.mode = ViewMode::Live;
                s.state.layout = None;
            }
        }
    }

    /// Make parked view `i` resident and park the resident view in its
    /// place, bringing the incoming view up to date with the text. The
    /// outgoing view stays among the parked ones meanwhile, where
    /// `any_view_rendered` sees it.
    fn bring_in(&mut self, i: usize) {
        let mut parked = std::mem::take(&mut self.parked);
        if let Some(s) = parked.get_mut(i) {
            let since = s.revision;
            std::mem::swap(&mut self.view, &mut s.state);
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
        let mut o = [self.view.caret, self.view.anchor];
        if self.buffer.map_offsets(since, &mut o) {
            [self.view.caret, self.view.anchor] = o;
        } else {
            // The changes are no longer known (too many, or the Buffer was
            // replaced): the clamped caret is only near where it was, and
            // a selection from it would name text the user never chose.
            [self.view.caret, self.view.anchor] = [o[0], o[0]];
        }
        self.view.goal_x = None;
        self.view.marked = None;
        self.view.ime_line = None;
        self.view.layout = None;
        self.view.format_cache = Default::default();
        self.view.dragging = false;
        self.view.drag_unit = None;
        self.drop_table_ui();
        self.view.cell_hint = None;
        self.view.a11y_notice = None;
        self.view.drop_hint = None;
        // The text may have moved a lone caret onto a grid table's delimiter
        // row or a pipe, where typing would break the table.
        self.settle_in_cell();
    }

    /// Run `f` on view `id`, resident for the call only. None if this
    /// Document has no such view.
    pub(crate) fn with_view<R>(&mut self, id: ViewId, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let known = id == self.view.id || self.parked.iter().any(|s| s.state.id == id);
        known.then(|| self.in_view(id, f))
    }

    /// Run `f` on view `id`, resident for the call only; on the resident
    /// view if this Document has no such view. Only for drawing a view
    /// this frame's render found (`with_view`): an event handler kept from
    /// an earlier frame uses `with_view`, so a view closed since does not
    /// act on another.
    pub(crate) fn in_view<R>(&mut self, id: ViewId, f: impl FnOnce(&mut Self) -> R) -> R {
        let Some(i) = self.parked.iter().position(|s| s.state.id == id) else {
            return f(self);
        };
        let resident = self.view.id;
        self.bring_in(i);
        let r = f(self);
        if let Some(j) = self.parked.iter().position(|s| s.state.id == resident) {
            self.bring_in(j);
        }
        r
    }

    /// Make view `id` the resident one: it has, or is getting, keyboard
    /// focus. The view it replaces keeps its IME composition as typed.
    /// False if this Document has no such view.
    pub(crate) fn make_resident(&mut self, id: ViewId) -> bool {
        if id == self.view.id {
            return true;
        }
        let Some(i) = self.parked.iter().position(|s| s.state.id == id) else {
            return false;
        };
        // The view it replaces stops any drag: its mouse-up may never come.
        self.end_composition();
        self.view.dragging = false;
        self.view.drag_unit = None;
        self.view.grip_drag = None;
        self.view.drag_cell = None;
        self.bring_in(i);
        true
    }

    /// Open another view of this Document, starting where the resident
    /// one is: same caret, selection, scroll position and View Mode. It
    /// becomes resident when it gets focus.
    pub(crate) fn add_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> ViewId {
        // A tab stop, as the first view's is (`Editor::open`).
        let focus = cx.focus_handle().tab_stop(true);
        let from = &self.view;
        let mut state = ViewState {
            geometry: from.geometry.clone(),
            column: from.column,
            metrics: from.metrics,
            caret: from.caret,
            anchor: from.anchor,
            scroll_y: from.scroll_y,
            focus_mode: from.focus_mode,
            ..ViewState::new(from.mode, focus)
        };
        let id = state.id;
        state.focus_sub = Some(Self::follow_focus(id, &state.focus, window, cx));
        self.parked.push(Parked {
            revision: self.buffer.revision(),
            state,
        });
        id
    }

    /// Close view `id`. The last view is never closed this way: closing
    /// the Document is (`request_close`). False if it was not closed.
    pub(crate) fn remove_view(&mut self, id: ViewId) -> bool {
        if self.parked.is_empty() {
            return false;
        }
        if id == self.view.id {
            let other = self.parked[0].state.id;
            self.make_resident(other);
        }
        let before = self.parked.len();
        self.parked.retain(|s| s.state.id != id);
        self.side_bar_drag = self.side_bar_drag.filter(|d| d.view != id);
        self.parked.len() != before
    }

    /// Make the resident view's focus handle make it resident again when
    /// it gets focus by any path (Tab, assistive technology).
    pub(crate) fn follow_resident_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.view.focus.clone();
        self.view.focus_sub = Some(Self::follow_focus(self.view.id, &focus, window, cx));
    }

    fn follow_focus(
        id: ViewId,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.on_focus(focus, window, move |e, _, cx| {
            if e.view.id != id && e.make_resident(id) {
                cx.notify();
            }
        })
    }

    /// The focus handle of view `id`.
    pub(crate) fn focus_of(&self, id: ViewId) -> Option<FocusHandle> {
        if id == self.view.id {
            return Some(self.view.focus.clone());
        }
        self.parked
            .iter()
            .find(|s| s.state.id == id)
            .map(|s| s.state.focus.clone())
    }
}
