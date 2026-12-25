//! Open Diagram: a Diagram in a dialog of its own, to zoom and pan.
//!
//! Only what shows is drawn. Once the view has rested a moment after a
//! zoom or pan, the part of the Diagram in view is drawn at the window's
//! pixels, off the UI thread ([`raster_part`], from its SVG read once).
//! Until it comes, the last part drawn is shown moved and scaled to where
//! it now is, so zooming and panning never wait. At any zoom it holds one
//! view's worth of pixels.
//!
//! It shows the Diagram as it was when opened. The dialog is gpui-kit's,
//! as the About dialog is; the drawing in it uses core GPUI only.

use crate::appearance::current as pal;
use gpui_kit::component::button::Button;
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use markaround_mermaid::{parse, raster_part, Diagram, Parsed, Part};
use std::sync::Arc;
use std::time::Duration;

/// The most it zooms in and out, and how much one step zooms.
const MAX_ZOOM: f32 = 8.0;
const MIN_ZOOM: f32 = 0.01;
const STEP: f32 = 1.25;
/// How far an arrow key pans, in the view's pixels.
const PAN: f32 = 48.0;
/// How long the view rests before what shows is drawn again.
const SETTLE: Duration = Duration::from_millis(40);
/// The view's share of the window's height.
const VIEW_SHARE: f32 = 0.7;

/// A part of the Diagram to draw, and in how many pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Want {
    part: Part,
    width: u32,
    height: u32,
}

/// The Diagram's view in the dialog.
pub(crate) struct DiagramView {
    diagram: Arc<Diagram>,
    /// The view's pixels per pixel of the Diagram.
    zoom: f32,
    /// The Diagram's point at the view's top left, in its pixels.
    at: (f32, f32),
    /// The zoom fits the Diagram in the view, as the view's size changes,
    /// until it is zoomed.
    fitted: bool,
    /// Where the view was last laid out, and the window's scale.
    bounds: Bounds<Pixels>,
    scale: f32,
    /// Its SVG, read once, when first drawn.
    parsed: Option<Parsed>,
    /// The part last drawn, and its pixels.
    shown: Option<(Want, Arc<RenderImage>)>,
    /// The part to be drawn once the view rests, and the wait and drawing
    /// for it, which a newer part replaces and closing drops; the part
    /// that could not be drawn.
    pending: Option<(Want, Task<()>)>,
    failed: Option<(Want, String)>,
    /// A press that pans as it moves: where it was, and `at` then.
    drag: Option<(Point<Pixels>, (f32, f32))>,
    focus: FocusHandle,
}

/// Open `diagram` in a dialog, with the keyboard in it. None if a dialog is
/// already open or the window has no dialog layer.
pub(crate) fn open(
    diagram: Diagram,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<DiagramView>> {
    if window.root::<gpui_kit::base::Root>().flatten().is_none() || window.has_active_dialog(cx) {
        return None;
    }
    let title = format!("Diagram ({})", diagram.kind);
    let view = cx.new(|cx| {
        // Its pixels leave the GPU's atlas with it.
        cx.on_release(|v: &mut DiagramView, cx| {
            if let Some((_, image)) = v.shown.take() {
                cx.drop_image(image, None);
            }
        })
        .detach();
        DiagramView::new(diagram, cx.focus_handle())
    });
    let body = view.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        // As the window's size changes.
        let width = (window.viewport_size().width * 0.9).max(px(320.));
        dialog.title(title.clone()).w(width).child(body.clone())
    });
    let focus = view.read(cx).focus.clone();
    window.focus(&focus, cx);
    Some(view)
}

impl DiagramView {
    fn new(diagram: Diagram, focus: FocusHandle) -> Self {
        DiagramView {
            diagram: Arc::new(diagram),
            zoom: 1.0,
            at: (0.0, 0.0),
            fitted: true,
            bounds: Bounds::default(),
            scale: 1.0,
            parsed: None,
            shown: None,
            pending: None,
            failed: None,
            drag: None,
            focus,
        }
    }

    /// The view's size, in its pixels.
    fn view_size(&self) -> (f32, f32) {
        (
            f32::from(self.bounds.size.width),
            f32::from(self.bounds.size.height),
        )
    }

    /// The Diagram's size, in its pixels: at least one each way.
    fn diagram_size(&self) -> (f32, f32) {
        let side = |v: f32| if v.is_finite() { v.max(1.0) } else { 1.0 };
        (side(self.diagram.width), side(self.diagram.height))
    }

    /// The zoom that fits the whole Diagram in the view, but never larger
    /// than its own size, nor smaller than [`MIN_ZOOM`].
    fn fit_zoom(&self) -> f32 {
        let (vw, vh) = self.view_size();
        let (dw, dh) = self.diagram_size();
        if vw <= 0.0 || vh <= 0.0 {
            return 1.0;
        }
        (vw / dw).min(vh / dh).clamp(MIN_ZOOM, 1.0)
    }

    /// The least it zooms out: half the fit, within [`MIN_ZOOM`].
    fn min_zoom(&self) -> f32 {
        (self.fit_zoom() / 2.0).max(MIN_ZOOM)
    }

    /// Keep the Diagram in view: centred on a side it doesn't fill, and
    /// never scrolled past its edges on a side it does.
    fn clamp(&mut self) {
        let (vw, vh) = self.view_size();
        let (dw, dh) = self.diagram_size();
        let axis = |at: f32, d: f32, v: f32, zoom: f32| {
            let shows = v / zoom;
            if d <= shows {
                (d - shows) / 2.0
            } else {
                at.clamp(0.0, d - shows)
            }
        };
        self.at = (
            axis(self.at.0, dw, vw, self.zoom),
            axis(self.at.1, dh, vh, self.zoom),
        );
    }

    /// Zoom to `zoom`, keeping the Diagram's point at `around` (from the
    /// view's top left) where it is.
    fn zoom_to(&mut self, zoom: f32, around: (f32, f32)) {
        if !(zoom.is_finite() && around.0.is_finite() && around.1.is_finite()) {
            return;
        }
        let zoom = zoom.clamp(self.min_zoom(), MAX_ZOOM);
        let p = (
            self.at.0 + around.0 / self.zoom,
            self.at.1 + around.1 / self.zoom,
        );
        self.zoom = zoom;
        self.at = (p.0 - around.0 / zoom, p.1 - around.1 / zoom);
        self.fitted = false;
        self.clamp();
    }

    /// Zoom by `k` around the view's centre.
    fn zoom_by(&mut self, k: f32) {
        let (vw, vh) = self.view_size();
        self.zoom_to(self.zoom * k, (vw / 2.0, vh / 2.0));
    }

    /// Show the Diagram at its own size, around the view's centre.
    fn actual_size(&mut self) {
        let (vw, vh) = self.view_size();
        self.zoom_to(1.0, (vw / 2.0, vh / 2.0));
    }

    /// Fit the whole Diagram in the view.
    fn fit(&mut self) {
        self.fitted = true;
        self.zoom = self.fit_zoom();
        self.clamp();
    }

    /// Pan by `d` of the view's pixels.
    fn pan(&mut self, d: (f32, f32)) {
        if !(d.0.is_finite() && d.1.is_finite()) {
            return;
        }
        self.at = (self.at.0 + d.0 / self.zoom, self.at.1 + d.1 / self.zoom);
        self.clamp();
    }

    /// The view was laid out at `bounds`: follow its size, and have what
    /// shows drawn.
    fn layout(&mut self, bounds: Bounds<Pixels>, scale: f32, cx: &mut Context<Self>) {
        if bounds != self.bounds || scale != self.scale {
            self.bounds = bounds;
            self.scale = scale;
            let was = self.zoom;
            if self.fitted {
                self.zoom = self.fit_zoom();
            }
            self.clamp();
            // The zoom's label was drawn before this.
            if self.zoom != was {
                cx.notify();
            }
        }
        self.request(cx);
    }

    /// The part in view, at the window's pixels.
    fn want(&self) -> Want {
        let (vw, vh) = self.view_size();
        Want {
            part: Part {
                x: self.at.0,
                y: self.at.1,
                w: vw / self.zoom,
                h: vh / self.zoom,
            },
            width: (vw * self.scale).ceil() as u32,
            height: (vh * self.scale).ceil() as u32,
        }
    }

    /// Have the part in view drawn once the view has rested a moment,
    /// unless it is shown, failed or already to be drawn. A part asked for
    /// before is given up: a pan or zoom starts the pause again.
    fn request(&mut self, cx: &mut Context<Self>) {
        let want = self.want();
        let (vw, vh) = self.view_size();
        let ok = [want.part.x, want.part.y, want.part.w, want.part.h]
            .iter()
            .all(|v| v.is_finite());
        let failed = self.failed.as_ref().is_some_and(|(w, _)| *w == want);
        if !ok || vw < 1.0 || vh < 1.0 || failed {
            return;
        }
        if self.shown.as_ref().is_some_and(|(w, _)| *w == want) {
            self.pending = None;
            return;
        }
        if self.pending.as_ref().is_some_and(|(w, _)| *w == want) {
            return;
        }
        let parsed = self.parsed.clone();
        let svg = self.diagram.clone();
        let bg = cx.background_executor().clone();
        let task = cx.spawn(async move |me, cx| {
            bg.timer(SETTLE).await;
            let drawn = bg
                .spawn(async move {
                    let parsed = match parsed {
                        Some(p) => p,
                        None => parse(&svg.svg, crate::diagrams::fonts())?,
                    };
                    let p = raster_part(&parsed, want.part, want.width, want.height)?;
                    let image = image::RgbaImage::from_raw(p.width, p.height, p.rgba)
                        .ok_or("The diagram has no pixels.")?;
                    Ok::<_, String>((parsed, crate::images::to_render(image)))
                })
                .await;
            me.update(cx, |v, cx| v.finish(want, drawn, cx)).ok();
        });
        self.pending = Some((want, task));
    }

    /// `want` was drawn, or could not be: show it, or say why. Not if a
    /// newer part is to be drawn instead.
    fn finish(
        &mut self,
        want: Want,
        drawn: Result<(Parsed, Arc<RenderImage>), String>,
        cx: &mut Context<Self>,
    ) {
        if !self.pending.as_ref().is_some_and(|(w, _)| *w == want) {
            if let Ok((parsed, image)) = drawn {
                self.parsed.get_or_insert(parsed);
                cx.drop_image(image, None);
            }
            return;
        }
        self.pending = None;
        match drawn {
            Ok((parsed, image)) => {
                self.parsed = Some(parsed);
                // The pixels it replaces leave the GPU's atlas.
                if let Some((_, old)) = self.shown.replace((want, image)) {
                    cx.drop_image(old, None);
                }
                self.failed = None;
            }
            Err(why) => self.failed = Some((want, why)),
        }
        cx.notify();
    }

    /// Where `p` in the window is, from the view's top left.
    fn local(&self, p: Point<Pixels>) -> (f32, f32) {
        let o = self.bounds.origin;
        (f32::from(p.x - o.x), f32::from(p.y - o.y))
    }

    fn wheel(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let d = ev.delta.pixel_delta(px(crate::LINE_H));
        let (dx, dy) = (f32::from(d.x), f32::from(d.y));
        if ev.modifiers.secondary(cx) {
            self.zoom_to(self.zoom * (dy / 200.0).exp(), self.local(ev.position));
        } else {
            self.pan((-dx, -dy));
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn pinch(&mut self, ev: &PinchEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.zoom_to(self.zoom * (1.0 + ev.delta), self.local(ev.position));
        cx.notify();
    }

    fn key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if k.modifiers.secondary(cx) || k.modifiers.alt {
            return;
        }
        match k.key.as_str() {
            "+" | "=" => self.zoom_by(STEP),
            "-" => self.zoom_by(1.0 / STEP),
            "0" => self.fit(),
            "1" => self.actual_size(),
            "left" => self.pan((-PAN, 0.0)),
            "right" => self.pan((PAN, 0.0)),
            "up" => self.pan((0.0, -PAN)),
            "down" => self.pan((0.0, PAN)),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// What to paint: the part last drawn, moved and scaled to where it is
    /// now, in window coordinates.
    fn placed(&self) -> Option<(Bounds<Pixels>, Arc<RenderImage>)> {
        let (w, image) = self.shown.as_ref()?;
        let p = &w.part;
        let o = self.bounds.origin;
        let place = Bounds::new(
            point(
                o.x + px((p.x - self.at.0) * self.zoom),
                o.y + px((p.y - self.at.1) * self.zoom),
            ),
            size(px(p.w * self.zoom), px(p.h * self.zoom)),
        );
        Some((place, image.clone()))
    }

    /// The zoom, in words.
    fn zoom_label(&self) -> String {
        format!("{:.0}%", self.zoom * 100.0)
    }
}

impl Render for DiagramView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let me = cx.entity();
        let height = (window.viewport_size().height * VIEW_SHARE).max(px(160.));
        let button = |id: &'static str, label: &'static str, key: &str, run: fn(&mut Self)| {
            Button::new(id)
                .label(label)
                .outline()
                // The view's keys (`key`), which are not bindings.
                .tooltip(format!("{label} ({key})"))
                .on_click(cx.listener(move |v, ev: &ClickEvent, window, cx| {
                    run(v);
                    // Pressed by keyboard it keeps the focus, to be
                    // pressed again: Enter in the view closes the dialog.
                    if !ev.is_keyboard() {
                        window.focus(&v.focus, cx);
                    }
                    cx.notify();
                }))
        };
        let view = div()
            .id("diagram-view")
            .track_focus(&self.focus)
            .h(height)
            .w_full()
            .overflow_hidden()
            .rounded_md()
            .cursor(if self.drag.is_some() {
                CursorStyle::ClosedHand
            } else {
                CursorStyle::OpenHand
            })
            .on_scroll(cx.listener(Self::wheel))
            .on_pinch(cx.listener(Self::pinch))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, ev: &MouseDownEvent, window, cx| {
                    v.drag = Some((ev.position, v.at));
                    window.focus(&v.focus, cx);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|v, ev: &MouseMoveEvent, _, cx| {
                let Some((from, at)) = v.drag else {
                    return;
                };
                if !ev.dragging() {
                    v.drag = None;
                    cx.notify();
                    return;
                }
                v.at = at;
                v.pan((
                    f32::from(from.x - ev.position.x),
                    f32::from(from.y - ev.position.y),
                ));
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|v, _: &MouseUpEvent, _, cx| {
                    v.drag = None;
                    cx.notify();
                }),
            )
            // Released outside the view.
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|v, _: &MouseUpEvent, _, cx| {
                    v.drag = None;
                    cx.notify();
                }),
            )
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let scale = window.scale_factor();
                        me.update(cx, |v, cx| {
                            v.layout(bounds, scale, cx);
                            v.placed()
                        })
                    },
                    |bounds, placed, window, _| {
                        window.paint_quad(fill(bounds, pal().code_block_bg));
                        if let Some((place, image)) = placed {
                            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                // One the atlas can't take is left out.
                                window
                                    .paint_image(place, place, Corners::default(), image, 0, false)
                                    .ok();
                            });
                        }
                    },
                )
                .size_full(),
            );
        // The keys work from the view and from the buttons.
        let all = div().on_key_down(cx.listener(Self::key));
        all.flex().flex_col().gap_2().child(view).child(
            crate::dialog_keys::buttons()
                .flex()
                .flex_row()
                .gap_1()
                .items_center()
                .child(button("diagram-zoom-out", "Zoom Out", "−", |v| {
                    v.zoom_by(1.0 / STEP)
                }))
                .child(button("diagram-zoom-in", "Zoom In", "+", |v| {
                    v.zoom_by(STEP)
                }))
                .child(button("diagram-fit", "Fit", "0", Self::fit))
                .child(button(
                    "diagram-actual",
                    "Actual Size",
                    "1",
                    Self::actual_size,
                ))
                .child(div().ml_2().text_sm().child(self.zoom_label()))
                .children(self.failed.as_ref().map(|(_, why)| {
                    div()
                        .ml_2()
                        .text_sm()
                        .text_color(pal().error)
                        .child(format!("This part could not be drawn: {why}"))
                })),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // The `gpui_kit::*` taken from above would shadow it.
    use core::prelude::v1::test;

    fn view(cx: &mut TestAppContext, w: f32, h: f32, vw: f32, vh: f32) -> DiagramView {
        let diagram = Diagram {
            svg: String::new(),
            width: w,
            height: h,
            kind: "flowchart",
        };
        let mut v = DiagramView {
            diagram: Arc::new(diagram),
            zoom: 1.0,
            at: (0.0, 0.0),
            fitted: true,
            bounds: Bounds::new(point(px(10.), px(20.)), size(px(vw), px(vh))),
            scale: 1.0,
            parsed: None,
            shown: None,
            pending: None,
            failed: None,
            drag: None,
            focus: cx.update(|cx| cx.focus_handle()),
        };
        v.fit();
        v
    }

    /// A Diagram larger than the view opens fitted to it; a smaller one at
    /// its own size, centred.
    #[gpui_kit::test]
    fn it_opens_fitted_or_at_its_own_size(cx: &mut TestAppContext) {
        let v = view(cx, 2000.0, 500.0, 800.0, 400.0);
        assert_eq!(v.zoom, 0.4);
        assert_eq!(v.at.0, 0.0);
        assert_eq!(v.at.1, -(400.0 / 0.4 - 500.0) / 2.0);
        let small = view(cx, 200.0, 100.0, 800.0, 400.0);
        assert_eq!(small.zoom, 1.0);
        assert_eq!(small.at, (-300.0, -150.0));
    }

    /// Zooming keeps the point under the pointer where it is, within the
    /// zoom's bounds.
    #[gpui_kit::test]
    fn zooming_keeps_the_point_under_the_pointer(cx: &mut TestAppContext) {
        let mut v = view(cx, 2000.0, 1000.0, 800.0, 400.0);
        v.zoom_to(1.0, (0.0, 0.0));
        v.pan((300.0, 200.0));
        let under = |v: &DiagramView| (v.at.0 + 100.0 / v.zoom, v.at.1 + 50.0 / v.zoom);
        let before = under(&v);
        v.zoom_to(2.0, (100.0, 50.0));
        assert_eq!(under(&v), before);
        assert!(!v.fitted);
        v.zoom_to(1000.0, (0.0, 0.0));
        assert_eq!(v.zoom, MAX_ZOOM);
        v.zoom_to(0.0, (0.0, 0.0));
        assert_eq!(v.zoom, v.fit_zoom() / 2.0);
    }

    /// Panning stops at the Diagram's edges.
    #[gpui_kit::test]
    fn panning_stops_at_the_edges(cx: &mut TestAppContext) {
        let mut v = view(cx, 2000.0, 1000.0, 800.0, 400.0);
        v.zoom_to(1.0, (0.0, 0.0));
        v.pan((-500.0, -500.0));
        assert_eq!(v.at, (0.0, 0.0));
        v.pan((5000.0, 5000.0));
        assert_eq!(v.at, (1200.0, 600.0));
        let w = v.want();
        assert_eq!(
            w.part,
            Part {
                x: 1200.0,
                y: 600.0,
                w: 800.0,
                h: 400.0
            }
        );
        assert_eq!((w.width, w.height), (800, 400));
    }

    /// The part last drawn is painted where it now is: moved by a pan,
    /// scaled by a zoom.
    #[gpui_kit::test]
    fn the_last_part_drawn_follows_the_view(cx: &mut TestAppContext) {
        let mut v = view(cx, 2000.0, 1000.0, 800.0, 400.0);
        v.zoom_to(1.0, (0.0, 0.0));
        let image = Arc::new(RenderImage::new(Vec::new()));
        v.shown = Some((v.want(), image));
        v.pan((100.0, 0.0));
        let (b, _) = v.placed().unwrap();
        assert_eq!(b.origin, point(px(10. - 100.), px(20.)));
        v.zoom_to(2.0, (0.0, 0.0));
        let (b, _) = v.placed().unwrap();
        assert_eq!(b.size, size(px(1600.), px(800.)));
    }

    /// Neon: a zoom or pan that is no number changes nothing; a Diagram
    /// too big to fit at the least zoom zooms out no further; Actual Size
    /// is its own size exactly.
    #[gpui_kit::test]
    fn no_zoom_or_pan_goes_astray(cx: &mut TestAppContext) {
        let mut v = view(cx, 2000.0, 1000.0, 800.0, 400.0);
        let was = (v.zoom, v.at);
        v.zoom_to(f32::NAN, (0.0, 0.0));
        v.zoom_to(2.0, (f32::INFINITY, 0.0));
        v.pan((f32::NAN, 0.0));
        assert_eq!((v.zoom, v.at), was);
        v.actual_size();
        assert_eq!(v.zoom, 1.0);

        let mut huge = view(cx, 100_000.0, 10.0, 320.0, 400.0);
        assert_eq!(huge.zoom, MIN_ZOOM);
        huge.zoom_by(1.0 / STEP);
        assert_eq!(huge.zoom, MIN_ZOOM);
        let mut odd = view(cx, f32::NAN, 10.0, 320.0, 400.0);
        odd.zoom_by(STEP);
        assert!(odd.zoom.is_finite() && odd.at.0.is_finite());
    }

    /// Codex: a part drawn after a newer one was asked for is not shown,
    /// and the newer one is still to be drawn; a part that can't be drawn
    /// says why.
    #[gpui_kit::test]
    fn a_stale_part_is_not_shown(cx: &mut TestAppContext) {
        let view = cx.new(|cx| {
            let mut v = DiagramView::new(red_box(2000.0, 1000.0), cx.focus_handle());
            v.bounds = Bounds::new(point(px(0.), px(0.)), size(px(800.), px(400.)));
            v.fit();
            v
        });
        view.update(cx, |v, cx| {
            v.zoom_to(1.0, (0.0, 0.0));
            let old = v.want();
            v.pan((100.0, 0.0));
            let new = v.want();
            assert_ne!(old, new);
            v.pending = Some((new, Task::ready(())));
            let image = Arc::new(RenderImage::new(Vec::new()));
            let parsed = parse(&v.diagram.svg, crate::diagrams::fonts()).unwrap();
            v.finish(old, Ok((parsed.clone(), image.clone())), cx);
            assert!(v.shown.is_none());
            assert_eq!(v.pending.as_ref().map(|p| p.0), Some(new));
            v.finish(new, Err("no".into()), cx);
            assert!(v.pending.is_none());
            assert_eq!(v.failed, Some((new, "no".to_string())));
            v.pending = Some((new, Task::ready(())));
            v.finish(new, Ok((parsed, image)), cx);
            assert_eq!(v.shown.as_ref().map(|s| s.0), Some(new));
            assert!(v.failed.is_none());
        });
    }

    /// A Diagram of a red box, `w` by `h`.
    fn red_box(w: f32, h: f32) -> Diagram {
        Diagram {
            svg: format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><rect width="{w}" height="{h}" fill="red"/></svg>"#
            ),
            width: w,
            height: h,
            kind: "flowchart",
        }
    }

    /// Enter on a focused zoom button presses it, as often as it is
    /// pressed, rather than closing the dialog; the view's keys work from
    /// there too.
    #[gpui_kit::test]
    fn enter_presses_the_focused_zoom_button(cx: &mut TestAppContext) {
        use crate::test_support::{dialog_open, press, tab_to};
        struct Blank;
        impl Render for Blank {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }
        crate::ribbon::init_for_tests(cx);
        let w = cx.add_window(|window, cx| {
            let blank = cx.new(|_| Blank);
            gpui_kit::base::Root::new(blank, window, cx)
        });
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        let view = vcx
            .update(|window, cx| open(red_box(3000.0, 2000.0), window, cx))
            .expect("opened");
        vcx.run_until_parked();
        let zoom = |vcx: &VisualTestContext| view.read_with(vcx, |v, _| v.zoom);
        tab_to(&mut vcx, "Actual Size");
        press(&mut vcx, "enter");
        assert!(dialog_open(&mut vcx));
        assert_eq!(zoom(&vcx), 1.0);
        tab_to(&mut vcx, "Zoom In");
        for key in ["enter", "enter", "space"] {
            press(&mut vcx, key);
            assert!(dialog_open(&mut vcx));
        }
        assert_eq!(zoom(&vcx), STEP * STEP * STEP);
        let at = view.read_with(&vcx, |v, _| v.at);
        press(&mut vcx, "right");
        assert_ne!(view.read_with(&vcx, |v, _| v.at), at);
        press(&mut vcx, "1");
        assert_eq!(zoom(&vcx), 1.0);
        // In the view, Enter is the dialog's.
        vcx.update(|w, cx| view.read(cx).focus.clone().focus(w, cx));
        press(&mut vcx, "enter");
        assert!(!dialog_open(&mut vcx));
    }

    /// Open Diagram opens a dialog with the keyboard in its view, which
    /// draws what shows, zooms with the keys, and closes on Escape.
    #[gpui_kit::test]
    fn it_opens_draws_zooms_and_closes(cx: &mut TestAppContext) {
        struct Blank;
        impl Render for Blank {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }
        crate::ribbon::init_for_tests(cx);
        let w = cx.add_window(|window, cx| {
            let blank = cx.new(|_| Blank);
            gpui_kit::base::Root::new(blank, window, cx)
        });
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        let view = vcx
            .update(|window, cx| open(red_box(3000.0, 2000.0), window, cx))
            .expect("opened");
        let settle = |vcx: &mut VisualTestContext| {
            for _ in 0..3 {
                vcx.run_until_parked();
                vcx.executor().advance_clock(SETTLE * 2);
                vcx.run_until_parked();
            }
        };
        settle(&mut vcx);
        assert!(vcx.update(|w, cx| w.has_active_dialog(cx)));
        assert!(vcx.update(|w, cx| view.read(cx).focus.is_focused(w)));
        // A second can't open over it.
        assert!(vcx
            .update(|window, cx| open(red_box(10.0, 10.0), window, cx))
            .is_none());
        let (zoom, drawn) = view.read_with(&vcx, |v, _| {
            let (w, _) = v.shown.as_ref().expect("drawn");
            assert!(v.fitted && v.zoom < 1.0);
            (v.zoom, *w)
        });
        assert_eq!(drawn, view.read_with(&vcx, |v, _| v.want()));

        vcx.simulate_keystrokes("=");
        settle(&mut vcx);
        view.read_with(&vcx, |v, _| {
            assert_eq!(v.zoom, zoom * STEP);
            assert!(!v.fitted);
            // What shows now is drawn: no more of it than the view.
            assert_eq!(v.shown.as_ref().unwrap().0, v.want());
        });

        // Neon: on a screen of twice the pixels, what shows is to be drawn
        // again with them.
        view.update(&mut vcx, |v, cx| {
            assert!(v.pending.is_none());
            let bounds = v.bounds;
            v.layout(bounds, v.scale * 2.0, cx);
            let (w, _) = v.pending.as_ref().expect("to be drawn again");
            assert_eq!(w.width, v.shown.as_ref().unwrap().0.width * 2);
        });
        settle(&mut vcx);

        // Neon: a drag let go of outside the view ends there.
        let (inside, outside) = view.read_with(&vcx, |v, _| {
            let b = v.bounds;
            (b.center(), point(b.center().x, b.top() - px(30.)))
        });
        vcx.simulate_mouse_down(inside, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(outside, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
        assert!(view.read_with(&vcx, |v, _| v.drag.is_none()));

        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert!(!vcx.update(|w, cx| w.has_active_dialog(cx)));
    }
}
