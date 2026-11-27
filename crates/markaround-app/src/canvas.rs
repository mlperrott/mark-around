//! The document canvas: a custom GPUI `Element` on core GPUI APIs only
//! (ADR-0001). It shapes and paints just the visible lines, so cost does not
//! grow with document length, and handles mouse placement and scrolling.

use crate::{Editor, FONT_FAMILY, FONT_SIZE, LINE_H, PAD};
use gpui_kit::*;

/// What the last paint produced, kept for mouse hit-testing.
pub(crate) struct CanvasLayout {
    bounds: Bounds<Pixels>,
    first_line: usize,
    lines: Vec<ShapedLine>,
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
        let (focused, scroll_y) = self.editor.update(cx, |e, _| {
            let total = px(e.buffer.len_lines() as f32 * LINE_H + 2.0 * PAD);
            let max_scroll = (total - bounds.size.height).max(px(0.));
            if e.follow_caret {
                let caret_top = px(e.buffer.line_of(e.caret) as f32 * LINE_H + PAD);
                if caret_top < e.scroll_y {
                    e.scroll_y = caret_top - pad;
                } else if caret_top + line_h > e.scroll_y + bounds.size.height {
                    e.scroll_y = caret_top + line_h - bounds.size.height + pad;
                }
                e.follow_caret = false;
            }
            e.scroll_y = e.scroll_y.clamp(px(0.), max_scroll);
            (e.focus.is_focused(window), e.scroll_y)
        });
        let e = self.editor.read(cx);

        let n_lines = e.buffer.len_lines();
        let first = ((scroll_y - pad).max(px(0.)) / line_h).floor() as usize;
        let last = ((((scroll_y + bounds.size.height) / line_h).ceil() as usize) + 1).min(n_lines);
        let font = font(FONT_FAMILY);
        let color: Hsla = rgb(0x1f2328).into();
        let sel_color: Hsla = rgba(0x2563eb55).into();
        let sel = e.sel();

        let mut lines = vec![];
        let mut quads = vec![];
        let mut shaped = vec![];
        let mut caret = None;
        for line in first..last {
            let text = e.buffer.line_text(line);
            let runs = if text.is_empty() {
                vec![]
            } else {
                vec![TextRun {
                    len: text.len(),
                    font: font.clone(),
                    color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }]
            };
            let sl =
                window
                    .text_system()
                    .shape_line(text.clone().into(), px(FONT_SIZE), &runs, None);
            let origin = point(
                bounds.left() + pad,
                bounds.top() + pad + px(line as f32 * LINE_H) - scroll_y,
            );
            let start = e.buffer.line_start(line);
            let end = start + text.len();
            // Selection: the part of this line inside the selection, plus a
            // stub when the line break itself is selected.
            if sel.start < sel.end && sel.start <= end && sel.end > start {
                let a = sel.start.clamp(start, end) - start;
                let b = sel.end.clamp(start, end) - start;
                let mut x1 = sl.x_for_index(b);
                if sel.end > end {
                    x1 += px(6.0);
                }
                quads.push(fill(
                    Bounds::from_corners(
                        point(origin.x + sl.x_for_index(a), origin.y),
                        point(origin.x + x1, origin.y + line_h),
                    ),
                    sel_color,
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
            },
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
            },
        );
        self.editor.update(cx, |e, _| e.layout = Some(layout));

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

        let editor = self.editor.clone();
        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && ev.button == MouseButton::Left
                && bounds.contains(&ev.position)
            {
                editor.update(cx, |e, cx| {
                    window.focus(&e.focus, cx);
                    e.dragging = true;
                    e.place_caret(ev.position, ev.modifiers.shift);
                    cx.notify();
                });
            }
        });
        let editor = self.editor.clone();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble && ev.pressed_button == Some(MouseButton::Left) {
                editor.update(cx, |e, cx| {
                    if e.dragging {
                        e.place_caret(ev.position, true);
                        cx.notify();
                    }
                });
            }
        });
        let editor = self.editor.clone();
        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble {
                editor.update(cx, |e, _| e.dragging = false);
            }
        });
        let editor = self.editor.clone();
        window.on_mouse_event(move |ev: &ScrollEvent, phase, _, cx| {
            if phase == DispatchPhase::Bubble && bounds.contains(&ev.position) {
                editor.update(cx, |e, cx| {
                    let delta = ev.delta.pixel_delta(px(LINE_H));
                    e.scroll_y -= delta.y;
                    cx.notify();
                });
            }
        });
    }
}

impl Editor {
    /// Map a window position to a byte offset using the last painted layout.
    pub(crate) fn offset_at_point(&self, p: Point<Pixels>) -> Option<usize> {
        let l = self.layout.as_ref()?;
        if l.lines.is_empty() {
            return Some(0);
        }
        let y = p.y - l.bounds.top() - px(PAD) + self.scroll_y;
        let line = ((y / px(LINE_H)).floor().max(0.) as usize)
            .clamp(l.first_line, l.first_line + l.lines.len() - 1);
        let shaped = &l.lines[line - l.first_line];
        let x = (p.x - l.bounds.left() - px(PAD)).max(px(0.));
        let idx = shaped.closest_index_for_x(x).min(shaped.len());
        Some(self.buffer.line_start(line) + idx)
    }

    pub(crate) fn place_caret(&mut self, p: Point<Pixels>, extend: bool) {
        if let Some(o) = self.offset_at_point(p) {
            self.move_to(o, extend, false);
        }
    }
}
