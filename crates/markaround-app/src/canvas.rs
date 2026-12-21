//! The document canvas: a custom GPUI `Element` on core GPUI APIs only
//! (ADR-0001). It shapes and paints just the visible lines, so cost does not
//! grow with document length, and handles mouse placement and scrolling.
//! Lines wrap into rows at the view's text column (`wrap.rs`); the geometry
//! holds each line's rows, estimated until the line is first painted.

use crate::appearance::current as pal;
use crate::code_font::code_family;
use crate::geometry::Geometry;
use crate::live::heading_scale;
use crate::preview::{LineView, RunStyle};
use crate::tables::{CellView, RowKind, TableRow};
use crate::wrap::{Column, Rows};
use crate::{Editor, FONT_SIZE, LINE_H, PAD};
use gpui_kit::*;
use markaround_syntax::decorate::Alert;
use markaround_table::Align;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

mod code;
#[cfg(test)]
mod drawing_tests;
mod frame;
mod grid;
mod measure;
mod paint;
mod pointer;
mod scroll;
mod shape;
mod sideways;
mod table;
#[cfg(test)]
mod tests;
mod text;

pub(crate) use code::CodeHit;
use code::*;
use frame::*;
use paint::*;
use scroll::*;
pub(crate) use scroll::{ScrollAnchor, ScrollDrag};
#[cfg(test)]
pub(crate) use shape::table_columns as column_widths;
use shape::*;
use sideways::*;
pub(crate) use sideways::{SideBarDrag, SideScrolls};
pub(crate) use table::Chrome;
use table::*;
use text::*;

/// Room for one block quote's bar, by which quoted text is indented.
pub(crate) const QUOTE_STEP: f32 = 16.0;
/// How far a code block's background starts left of its text.
pub(crate) const CODE_INSET: f32 = 6.0;
/// Space between a table cell's border and its text.
pub(crate) const CELL_PAD: f32 = 8.0;
/// The narrowest a table column's text area is drawn.
pub(crate) const MIN_CELL_W: f32 = 16.0;

/// The most a lazy continuation line is indented to start under its list
/// item's text: half of the least room a Document has.
const MAX_LEAD: f32 = 160.0;

/// How far a line's text is indented: to make room for its quote bars, and
/// to start under its list item's text (`LineView::lead`).
pub(crate) fn indent(view: &LineView, window: &Window) -> Pixels {
    let bars = px(QUOTE_STEP * view.quotes.len() as f32);
    if view.lead.is_empty() {
        return bars;
    }
    bars + shape::prose_width(&view.lead, window).min(px(MAX_LEAD))
}

/// A Diagram as painted, for hit-testing: where its picture and error are.
struct DiagramBox {
    lines: Range<usize>,
    /// Its source is hidden: a click on it reveals the source.
    hidden: bool,
    bounds: Bounds<Pixels>,
}

/// What the last paint produced, kept for mouse hit-testing. It is dropped
/// whenever the text changes, because it no longer matches the buffer.
pub(crate) struct CanvasLayout {
    pub(crate) bounds: Bounds<Pixels>,
    lines: Vec<PaintedLine>,
    /// The geometry these lines were painted with. Moving the caret into or
    /// out of a table changes the current one; hit-tests use this.
    pub(crate) geometry: Rc<Geometry>,
    /// The scroll offset these lines were painted at.
    scroll_y: Pixels,
    max_scroll: Pixels,
    /// Whole lines that fit in the viewport (for Page Up/Down).
    pub(crate) page_lines: usize,
    /// The grid tables painted, with their chrome.
    pub(crate) tables: Vec<TableBox>,
    /// The placeholders of blocked remote images: a click loads them.
    pub(crate) remote_buttons: Vec<Bounds<Pixels>>,
    /// The fenced code blocks painted.
    pub(crate) code_boxes: Vec<CodeBox>,
    /// The Diagrams painted.
    diagrams: Vec<DiagramBox>,
    /// The tables and code blocks painted that scroll sideways.
    wides: Vec<Wide>,
    /// The canvas's hitbox: hovered unless something is over it.
    pub(crate) hitbox: Hitbox,
    /// The window x where the text column starts.
    pub(crate) text_left: Pixels,
    /// The vertical scrollbar, when the Document is taller than the view.
    pub(crate) scrollbar: Option<Scrollbar>,
    /// The Appearance its lines were shaped in: their colours are theirs.
    appearance: crate::appearance::Appearance,
}

impl CanvasLayout {
    /// The Diagram painted at `p`, if its source is hidden.
    fn hidden_diagram(&self, p: Point<Pixels>) -> Option<&DiagramBox> {
        self.diagrams
            .iter()
            .find(|d| d.hidden && d.bounds.contains(&p))
    }

    /// The middles of the pictures whose source is hidden.
    #[cfg(test)]
    pub(crate) fn hidden_pictures(&self) -> Vec<Point<Pixels>> {
        let hidden = self.diagrams.iter().filter(|d| d.hidden);
        hidden.map(|d| d.bounds.center()).collect()
    }
}

/// The canvas of one view of a Document (`views.rs`).
pub(crate) struct EditorCanvas {
    editor: Entity<Editor>,
    view: crate::views::ViewId,
}

impl EditorCanvas {
    pub fn new(editor: Entity<Editor>, view: crate::views::ViewId) -> Self {
        Self { editor, view }
    }
}

/// One row of text to paint: where, how tall, and the left and right it is
/// cut off at (a line that doesn't wrap, a table scrolled sideways).
type TextRow = (Point<Pixels>, Pixels, ShapedLine, Option<(Pixels, Pixels)>);

pub(crate) struct Prepaint {
    layers: Layers,
    layout: CanvasLayout,
    hitbox: Hitbox,
}

/// The lines measured for this frame: each one's view and rows. A table
/// row drawn as a grid has no rows but its cells', laid out as if its table
/// were not scrolled sideways.
type Frame = HashMap<usize, (LineView, Rows, Vec<PaintedCell>)>;

impl Element for EditorCanvas {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepaint {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let view = self.view;
        self.editor.update(cx, |e, cx| {
            e.in_view(view, |e| e.draw_frame(view, bounds, hitbox, window, cx))
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut Prepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Share the layout with the mouse handlers.
        let hitbox = prepaint.hitbox.clone();
        let layout = std::mem::replace(
            &mut prepaint.layout,
            CanvasLayout {
                appearance: crate::appearance::appearance(),
                bounds,
                lines: vec![],
                geometry: Rc::new(Geometry::uniform(LINE_H)),
                scroll_y: px(0.),
                max_scroll: px(0.),
                page_lines: 1,
                tables: vec![],
                remote_buttons: vec![],
                code_boxes: vec![],
                diagrams: vec![],
                wides: vec![],
                hitbox,
                text_left: bounds.left(),
                scrollbar: None,
            },
        );
        let scrollbar = layout.scrollbar;
        let view = self.view;
        let focus = self.editor.update(cx, |e, _| {
            e.in_view(view, |e| {
                e.view.layout = Some(layout);
                e.view.focus.clone()
            })
        });
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.paint_quad(fill(bounds, pal().background));
            for q in prepaint.layers.under.drain(..) {
                window.paint_quad(q);
            }
            // A row of a line that doesn't wrap is cut off at its edge.
            let cut = |at: Option<(Pixels, Pixels)>| {
                at.map(|(l, r)| ContentMask {
                    bounds: Bounds::from_corners(point(l, bounds.top()), point(r, bounds.bottom())),
                })
            };
            // Inline code backgrounds go under the selection.
            for (origin, h, line, right) in &prepaint.layers.lines {
                window.with_content_mask(cut(*right), |window| {
                    let _ = line.paint_background(*origin, *h, TextAlign::Left, None, window, cx);
                });
            }
            for q in prepaint.layers.quads.drain(..) {
                window.paint_quad(q);
            }
            for (b, image, sides) in prepaint.layers.images.drain(..) {
                // A frame the atlas can't take is left out; the next
                // paint tries again.
                window.with_content_mask(cut(sides), |window| {
                    window
                        .paint_image(b, b, Corners::default(), image, 0, false)
                        .ok();
                });
            }
            for (origin, h, line, right) in &prepaint.layers.lines {
                window.with_content_mask(cut(*right), |window| {
                    let _ = line.paint(*origin, *h, TextAlign::Left, None, window, cx);
                });
            }
            for q in prepaint.layers.over.drain(..) {
                window.paint_quad(q);
            }
            for (q, (origin, h, label, _)) in prepaint.layers.buttons.drain(..) {
                window.paint_quad(q);
                let _ = label.paint(origin, h, TextAlign::Left, None, window, cx);
            }
            for p in prepaint.layers.checks.drain(..) {
                window.paint_path(p, pal().on_link);
            }
            // Over everything but the caret, which stays bright.
            for d in prepaint.layers.dim.drain(..) {
                window.paint_quad(fill(d, pal().focus_veil));
            }
            if let Some(c) = prepaint.layers.caret.take() {
                window.paint_quad(c);
            }
            if let Some(c) = prepaint.layers.drop_caret.take() {
                window.paint_quad(c);
            }
            if let Some(sb) = scrollbar {
                let dragging = self
                    .editor
                    .read(cx)
                    .scrollbar_drag
                    .is_some_and(|d| d.view == view);
                window.paint_quad(quad(
                    sb.thumb,
                    px(SCROLLBAR_W / 2.),
                    if dragging {
                        pal().thumb_hot
                    } else {
                        pal().thumb
                    },
                    px(0.),
                    transparent_black(),
                    BorderStyle::Solid,
                ));
            }
        });

        let (editor, hitbox) = (self.editor.clone(), prepaint.hitbox.clone());
        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hitbox.is_hovered(window) {
                return;
            }
            if crate::context_menu::opens(ev) {
                editor.update(cx, |e, cx| {
                    if !e.make_resident(view) {
                        return;
                    }
                    window.focus(&e.view.focus, cx);
                    e.context_click(ev.position, window, cx);
                    // Or the editor, focused by a click, would take the
                    // keyboard from the menu.
                    window.prevent_default();
                    cx.notify();
                });
            } else if ev.button == MouseButton::Left {
                editor.update(cx, |e, cx| {
                    // A click in a view makes it the focused one. A view
                    // closed since this frame was drawn takes no clicks.
                    if !e.make_resident(view) {
                        return;
                    }
                    window.focus(&e.view.focus, cx);
                    if e.scrollbar_down(view, ev.position) || e.side_bar_down(view, ev.position) {
                        cx.notify();
                        return;
                    }
                    let plain = ev.click_count == 1 && !ev.modifiers.shift;
                    // A code block's copy button copies its code, in Live
                    // Preview and Reading Mode alike; the caret stays.
                    match e.code_hover_at(ev.position).filter(|_| plain) {
                        Some((start, CodeHit::Copy)) => {
                            e.copy_code_block(start, cx);
                            cx.notify();
                            return;
                        }
                        Some((start, CodeHit::Wrap)) => {
                            e.toggle_code_wrap(start);
                            cx.notify();
                            return;
                        }
                        Some((start, CodeHit::Open)) => {
                            e.open_diagram(start, window, cx);
                            // The keyboard is in the dialog: as below.
                            window.prevent_default();
                            cx.notify();
                            return;
                        }
                        Some((start, CodeHit::Menu)) => {
                            e.open_diagram_menu(start, ev.position, window, cx);
                            // Or the editor, focused by a click, would take
                            // the keyboard from the menu.
                            window.prevent_default();
                            cx.notify();
                            return;
                        }
                        _ => {}
                    }
                    // In Reading Mode a click follows a link (PRD 4.3);
                    // checkboxes and table chrome are locked.
                    if plain && e.view.mode == crate::live::ViewMode::Reading {
                        let to = e.char_at_point(ev.position).and_then(|o| e.target_at(o));
                        if let Some(to) = to {
                            e.follow(&to, window, cx);
                            cx.notify();
                            return;
                        }
                    }
                    let editable = !e.locked();
                    if plain && editable && !ev.modifiers.secondary(cx) {
                        if let Some((ls, ss, ch)) = e.chrome_at(ev.position) {
                            e.chrome_click(ls, ss, ch, window, cx);
                            cx.notify();
                            return;
                        }
                    }
                    if plain && e.remote_button_at(ev.position) {
                        e.allow_remote(None, cx);
                        cx.notify();
                        // The Workspace's remote images bar goes away.
                        window.refresh();
                        return;
                    }
                    if plain && editable && !ev.modifiers.secondary(cx) {
                        if let Some(r) = e.task_at_point(ev.position) {
                            e.toggle_task(r);
                            cx.notify();
                            return;
                        }
                    }
                    if plain && ev.modifiers.secondary(cx) {
                        let to = e.char_at_point(ev.position).and_then(|o| e.target_at(o));
                        if let Some(to) = to {
                            e.follow(&to, window, cx);
                            cx.notify();
                            return;
                        }
                    }
                    // A click on a Diagram reveals its source, which moves
                    // what is under the pointer: no drag selects from there.
                    e.view.dragging = e.view.mode == crate::live::ViewMode::Reading
                        || !e.on_hidden_diagram(ev.position);
                    e.click(ev.position, ev.click_count, ev.modifiers.shift);
                    // A drag from a cell to another selects cells, to
                    // edit; while locked, it selects text to copy.
                    e.view.drag_cell = if plain && editable {
                        e.table_cell_at(ev.position).map(|(ls, ss, r, c)| {
                            crate::structure::DragCell {
                                lines_start: ls,
                                span_start: ss,
                                cell: (r, c),
                                offset: e.view.caret,
                            }
                        })
                    } else {
                        None
                    };
                    cx.notify();
                });
            }
        });
        let editor = self.editor.clone();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            editor.update(cx, |e, cx| {
                e.with_view(view, |e| {
                    // The button may have been released outside the window.
                    if ev.pressed_button != Some(MouseButton::Left) {
                        e.scrollbar_drag = None;
                        e.side_bar_drag = None;
                        e.view.dragging = false;
                        e.view.drag_unit = None;
                        e.view.drag_cell = None;
                        e.view.grip_drag = None;
                        let hover = e.table_hover_at(ev.position);
                        let chrome = e.chrome_at(ev.position).map(|(ls, _, c)| (ls, c));
                        let code = e.code_hover_at(ev.position);
                        let link = e
                            .char_at_point(ev.position)
                            .and_then(|o| e.tip_at(o))
                            .map(|(start, tip)| (start, tip.into()));
                        if (hover, chrome, code)
                            != (e.view.table_hover, e.view.chrome_hover, e.view.code_hover)
                            || link != e.view.link_hover
                        {
                            e.view.link_hover = link;
                            e.view.table_hover = hover;
                            e.view.chrome_hover = chrome;
                            e.view.code_hover = code;
                            cx.notify();
                        }
                    } else if e.scrollbar_drag.is_some_and(|d| d.view == view) {
                        if e.drag_scrollbar(ev.position) {
                            cx.notify();
                        }
                    } else if e.side_bar_drag.is_some_and(|d| d.view == view) {
                        if e.drag_side_bar(ev.position) {
                            cx.notify();
                        }
                    } else if e.view.grip_drag.is_some() {
                        if e.drag_grip(ev.position) {
                            cx.notify();
                        }
                    } else if e.view.dragging {
                        e.drag_to(ev.position);
                        cx.notify();
                    }
                })
            });
        });
        let editor = self.editor.clone();
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                editor.update(cx, |e, cx| {
                    e.with_view(view, |e| {
                        if e.scrollbar_drag.take().is_some() || e.side_bar_drag.take().is_some() {
                            cx.notify();
                        }
                        e.view.dragging = false;
                        e.view.drag_unit = None;
                        e.view.drag_cell = None;
                        if let Some(g) = e.view.grip_drag.take() {
                            e.drop_grip(g, window, cx);
                            cx.notify();
                        }
                    })
                });
            }
        });
        let (editor, hitbox) = (self.editor.clone(), prepaint.hitbox.clone());
        window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                editor.update(cx, |e, cx| {
                    e.with_view(view, |e| {
                        let d = ev.delta.pixel_delta(px(LINE_H));
                        // Sideways, over a wide table, code block or Diagram, scrolls
                        // it. Shift turns a wheel sideways, on the systems
                        // that have not done so already.
                        let dx = if ev.modifiers.shift && d.x == px(0.) {
                            d.y
                        } else {
                            d.x
                        };
                        if (ev.modifiers.shift || dx.abs() > d.y.abs())
                            && e.wheel_sideways(ev.position, dx)
                        {
                            e.view.table_hover = None;
                            e.view.chrome_hover = None;
                            cx.notify();
                            return;
                        }
                        let max = e.view.layout.as_ref().map_or(px(0.), |l| l.max_scroll);
                        let next = (e.view.scroll_y - d.y).clamp(px(0.), max);
                        if next != e.view.scroll_y {
                            e.view.scroll_y = next;
                            // The table under the pointer moved with the text;
                            // the next mouse move finds it again.
                            e.view.table_hover = None;
                            e.view.chrome_hover = None;
                            e.view.code_hover = None;
                            e.view.link_hover = None;
                            cx.notify();
                        }
                    })
                });
            }
        });
    }
}
