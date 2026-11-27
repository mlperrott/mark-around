//! The document canvas: a custom GPUI `Element` on core GPUI APIs only
//! (ADR-0001). It shapes and paints just the visible lines, so cost does not
//! grow with document length, and handles mouse placement and scrolling.

use crate::{Editor, FONT_FAMILY, FONT_SIZE, LINE_H, PAD};
use gpui_kit::*;

/// What the last paint produced, kept for mouse hit-testing. It is dropped
/// whenever the text changes, because it no longer matches the buffer.
pub(crate) struct CanvasLayout {
    bounds: Bounds<Pixels>,
    first_line: usize,
    lines: Vec<ShapedLine>,
    /// The scroll offset these lines were painted at.
    scroll_y: Pixels,
    max_scroll: Pixels,
    /// Whole lines that fit in the viewport (for Page Up/Down).
    pub(crate) page_lines: usize,
}

pub(crate) struct EditorCanvas {
    editor: Entity<Editor>,
}

impl EditorCanvas {
    pub fn new(editor: Entity<Editor>) -> Self {
        Self { editor }
    }
}

pub(crate) struct Prepaint {
    lines: Vec<(Point<Pixels>, ShapedLine)>,
    quads: Vec<PaintQuad>,
    caret: Option<PaintQuad>,
    layout: CanvasLayout,
    hitbox: Hitbox,
}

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
        let line_h = px(LINE_H);
        let pad = px(PAD);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let active = window.is_window_active();
        let (focused, scroll_y, max_scroll) = self.editor.update(cx, |e, _| {
            let scroll_before = e.scroll_y;
            let total = px(e.buffer.len_lines() as f32 * LINE_H + 2.0 * PAD);
            let max_scroll = (total - bounds.size.height).max(px(0.));
            e.scroll_y = e.scroll_y.clamp(px(0.), max_scroll);
            // Wait for a real viewport before consuming the request.
            if e.follow_caret && bounds.size.height > px(0.) {
                // Keep a margin, but never more than fits around one line.
                let margin = pad.min(((bounds.size.height - line_h) / 2.).max(px(0.)));
                let top = px(e.buffer.line_of(e.caret) as f32 * LINE_H + PAD);
                if top - margin < e.scroll_y {
                    e.scroll_y = top - margin;
                } else if top + line_h + margin > e.scroll_y + bounds.size.height {
                    e.scroll_y = top + line_h + margin - bounds.size.height;
                }
                e.scroll_y = e.scroll_y.clamp(px(0.), max_scroll);
                e.follow_caret = false;
            }
            // Keep the IME candidate window next to the text when it moves.
            if e.marked.is_some() && e.scroll_y != scroll_before {
                window.invalidate_character_coordinates();
            }
            (e.focus.is_focused(window) && active, e.scroll_y, max_scroll)
        });
        let e = self.editor.read(cx);

        let n_lines = e.buffer.len_lines();
        let last = (((scroll_y + bounds.size.height - pad).max(px(0.)) / line_h).ceil() as usize)
            .min(n_lines);
        let first = (((scroll_y - pad).max(px(0.)) / line_h).floor() as usize).min(last);
        let font = font(FONT_FAMILY);
        let color: Hsla = rgb(0x1f2328).into();
        let sel_color: Hsla = rgba(0x2563eb55).into();
        let sel = e.sel();
        let marked = e.marked.clone();

        let mut lines = vec![];
        let mut quads = vec![];
        let mut shaped = vec![];
        let mut caret = None;
        for line in first..last {
            let text = e.buffer.line_text(line);
            let text_len = text.len();
            let sl = if text_len == 0 {
                ShapedLine::default()
            } else {
                let run = [TextRun {
                    len: text_len,
                    font: font.clone(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }];
                window
                    .text_system()
                    .shape_line(text.into(), px(FONT_SIZE), &run, None)
            };
            let origin = point(
                bounds.left() + pad,
                bounds.top() + pad + px(line as f32 * LINE_H) - scroll_y,
            );
            let start = e.buffer.line_start(line);
            let end = start + text_len;
            // Selection: the part of this line inside the selection, plus a
            // stub when the line break itself is selected.
            if sel.start < sel.end && sel.start <= end && sel.end > start {
                let a = sel.start.clamp(start, end) - start;
                let b = sel.end.clamp(start, end) - start;
                let (x0, mut x1) = (sl.x_for_index(a), sl.x_for_index(b));
                if sel.end > end {
                    x1 += px(6.0);
                }
                let (left, right) = (x0.min(x1), x0.max(x1));
                quads.push(fill(
                    Bounds::from_corners(
                        point(origin.x + left, origin.y),
                        point(origin.x + right, origin.y + line_h),
                    ),
                    sel_color,
                ));
            }
            // IME composition: underline the marked text.
            if let Some(m) = marked.as_ref().filter(|m| m.start < end && m.end > start) {
                let a = sl.x_for_index(m.start.clamp(start, end) - start);
                let b = sl.x_for_index(m.end.clamp(start, end) - start);
                quads.push(fill(
                    Bounds::from_corners(
                        point(origin.x + a, origin.y + line_h - px(3.0)),
                        point(origin.x + b.max(a + px(1.0)), origin.y + line_h - px(2.0)),
                    ),
                    color,
                ));
            }
            if focused && e.caret >= start && e.caret <= end {
                let x = origin.x + sl.x_for_index(e.caret - start);
                caret = Some(fill(
                    Bounds::new(point(x, origin.y), size(px(2.0), line_h)),
                    rgb(0x2563eb),
                ));
            }
            shaped.push(sl.clone());
            lines.push((origin, sl));
        }
        Prepaint {
            lines,
            quads,
            caret,
            layout: CanvasLayout {
                bounds,
                first_line: first,
                lines: shaped,
                scroll_y,
                max_scroll,
                page_lines: ((bounds.size.height / line_h).floor() as usize).max(1),
            },
            hitbox,
        }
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
        let layout = std::mem::replace(
            &mut prepaint.layout,
            CanvasLayout {
                bounds,
                first_line: 0,
                lines: vec![],
                scroll_y: px(0.),
                max_scroll: px(0.),
                page_lines: 1,
            },
        );
        let focus = self.editor.update(cx, |e, _| {
            e.layout = Some(layout);
            e.focus.clone()
        });
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.editor.clone()),
            cx,
        );

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.paint_quad(fill(bounds, rgb(0xffffff)));
            for q in prepaint.quads.drain(..) {
                window.paint_quad(q);
            }
            for (origin, line) in &prepaint.lines {
                let _ = line.paint(*origin, px(LINE_H), TextAlign::Left, None, window, cx);
            }
            if let Some(c) = prepaint.caret.take() {
                window.paint_quad(c);
            }
        });

        let (editor, hitbox) = (self.editor.clone(), prepaint.hitbox.clone());
        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && ev.button == MouseButton::Left
                && hitbox.is_hovered(window)
            {
                editor.update(cx, |e, cx| {
                    window.focus(&e.focus, cx);
                    e.dragging = true;
                    e.click(ev.position, ev.click_count, ev.modifiers.shift);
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
                // The button may have been released outside the window.
                if ev.pressed_button != Some(MouseButton::Left) {
                    e.dragging = false;
                    e.drag_unit = None;
                } else if e.dragging {
                    e.drag_to(ev.position);
                    cx.notify();
                }
            });
        });
        let editor = self.editor.clone();
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                editor.update(cx, |e, _| {
                    e.dragging = false;
                    e.drag_unit = None;
                });
            }
        });
        let (editor, hitbox) = (self.editor.clone(), prepaint.hitbox.clone());
        window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                editor.update(cx, |e, cx| {
                    let max = e.layout.as_ref().map_or(px(0.), |l| l.max_scroll);
                    let next = (e.scroll_y - ev.delta.pixel_delta(px(LINE_H)).y).clamp(px(0.), max);
                    if next != e.scroll_y {
                        e.scroll_y = next;
                        cx.notify();
                    }
                });
            }
        });
    }
}

impl Editor {
    /// Map a window position to a byte offset using the last painted layout.
    /// Always returns a valid char boundary within the current buffer.
    pub(crate) fn offset_at_point(&self, p: Point<Pixels>) -> Option<usize> {
        let l = self.layout.as_ref()?;
        let n_lines = self.buffer.len_lines();
        let y = p.y - l.bounds.top() - px(PAD) + l.scroll_y;
        if y < px(0.) {
            return Some(0);
        }
        let line = (y / px(LINE_H)).floor() as usize;
        if line >= n_lines {
            return Some(self.buffer.len_bytes());
        }
        let Some(shaped) = line.checked_sub(l.first_line).and_then(|i| l.lines.get(i)) else {
            // Outside the painted window (dragging past the viewport).
            return Some(if line < l.first_line {
                self.buffer.line_start(line)
            } else {
                self.buffer.line_end(line)
            });
        };
        let text = self.buffer.line_text(line);
        let x = (p.x - l.bounds.left() - px(PAD)).max(px(0.));
        let mut idx = shaped.closest_index_for_x(x).min(text.len());
        while !text.is_char_boundary(idx) {
            idx -= 1;
        }
        Some(self.buffer.line_start(line) + idx)
    }

    /// A left click: place the caret, or select the word (double click) or
    /// line (triple click) under the pointer.
    fn click(&mut self, p: Point<Pixels>, count: usize, extend: bool) {
        let Some(o) = self.offset_at_point(p) else {
            return;
        };
        self.drag_unit = None;
        let Some(r) = self.unit_at(count, o) else {
            return self.move_to(o, extend, false);
        };
        self.move_to(r.start, false, false);
        self.move_to(r.end, true, false);
        self.drag_unit = Some((count, r));
    }

    /// The word (count 2) or line (count 3) at `o`.
    fn unit_at(&self, count: usize, o: usize) -> Option<std::ops::Range<usize>> {
        match count {
            2 => Some(self.buffer.word_at(o)),
            3 => Some(self.buffer.line_range(o)),
            _ => None,
        }
    }

    /// Extend the selection to the pointer while dragging.
    pub(crate) fn drag_to(&mut self, p: Point<Pixels>) {
        let Some(o) = self.offset_at_point(p) else {
            return;
        };
        match self.drag_unit.clone() {
            // Union of the first unit and the unit under the pointer, with
            // the caret on the side the pointer is.
            Some((count, first)) => {
                let here = self.unit_at(count, o).unwrap_or(o..o);
                if here.start < first.start {
                    self.move_to(first.end, false, false);
                    self.move_to(here.start, true, false);
                } else {
                    self.move_to(first.start, false, false);
                    self.move_to(here.end.max(first.end), true, false);
                }
            }
            None => self.move_to(o, true, false),
        }
    }
}
