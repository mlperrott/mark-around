//! Tests of what a frame draws, where hit-testing does not show it.

use super::*;
use crate::find::FindMarks;
use crate::live::ViewMode;
// The `gpui_kit::*` this takes from `canvas.rs` would shadow it.
use core::prelude::v1::test;
use markaround_text::Buffer;

/// A canvas that returns what it would paint instead of painting it, which
/// uses it up.
struct Probe(EditorCanvas);

impl Element for Probe {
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
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.0.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepaint {
        self.0
            .prepaint(id, inspector_id, bounds, &mut (), window, cx)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        _: &mut Prepaint,
        _: &mut Window,
        _: &mut App,
    ) {
    }
}

/// The size of the window, and of the canvas in it: the window draws its own
/// too, and one of another size would scroll elsewhere.
const VIEW: Size<Pixels> = Size {
    width: px(800.),
    height: px(600.),
};

/// An Editor of `text` in an active window, with the keyboard.
fn editor(cx: &mut TestAppContext, text: &str) -> (WindowHandle<Editor>, VisualTestContext) {
    let text = text.to_string();
    let w = cx.add_window(move |_, cx| {
        let mut e = Editor::open(None, cx.focus_handle());
        e.buffer = Buffer::open(text.as_bytes()).unwrap();
        e.live.reset();
        e
    });
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    vcx.simulate_resize(VIEW);
    w.update(&mut vcx, |e, window, cx| {
        window.activate_window();
        window.focus(&e.view.focus, cx);
    })
    .unwrap();
    vcx.run_until_parked();
    (w, vcx)
}

/// What the canvas draws now.
fn draw(w: WindowHandle<Editor>, vcx: &mut VisualTestContext) -> Prepaint {
    let editor = w.root(vcx).unwrap();
    let view = w.update(vcx, |e, _, _| e.view.id).unwrap();
    let space = VIEW.map(AvailableSpace::Definite);
    let (_, p) = vcx.draw(Point::default(), space, |_, _| {
        Probe(EditorCanvas::new(editor, view))
    });
    assert_eq!(p.layout.bounds.size, VIEW);
    p
}

/// The boxes among `quads` filled with `color`.
fn filled(quads: &[PaintQuad], color: impl Into<Background>) -> Vec<Bounds<Pixels>> {
    let color = color.into();
    quads
        .iter()
        .filter(|q| q.background == color)
        .map(|q| q.bounds)
        .collect()
}

/// `line` as drawn, and the window point its cells are placed from.
fn row(p: &Prepaint, line: usize) -> (&PaintedLine, Point<Pixels>) {
    let l = &p.layout;
    let pl = l.lines.iter().find(|pl| pl.line == line).expect("in view");
    let top = l.bounds.top() + px(PAD + l.geometry.y_of(line)) - l.scroll_y;
    (pl, point(l.text_left, top))
}

// Lines: 2 header, 3 delimiter, 4 and 5 body rows.
const TABLE: &str = "para\n\n| head | two |\n|---|---|\n| abcd | efgh |\n| ijkl | mnop |\n\nend\n";

#[gpui_kit::test]
fn the_caret_is_drawn_in_its_table_cell(cx: &mut TestAppContext) {
    let (w, mut vcx) = editor(cx, TABLE);
    w.update(&mut vcx, |e, _, _| {
        e.move_to(TABLE.find("gh").unwrap(), false, false);
    })
    .unwrap();
    let p = draw(w, &mut vcx);
    let (pl, at) = row(&p, 4);
    let cell = &pl.cells[1];
    let (_, x) = cell.position(cell.disp.start + 2);
    assert!(x > cell.row_x(0), "past the cell's first letters");
    let caret = p.layers.caret.as_ref().expect("a caret").bounds;
    assert_eq!(
        caret,
        Bounds::new(point(at.x + x, at.y), size(px(2.), px(LINE_H)))
    );
    // Reading Mode has none, nor has a window that is not active.
    let mode = |e: &mut Editor, m| e.set_view_mode(m);
    w.update(&mut vcx, |e, _, _| mode(e, ViewMode::Reading))
        .unwrap();
    assert!(draw(w, &mut vcx).layers.caret.is_none());
    w.update(&mut vcx, |e, _, _| mode(e, ViewMode::Live))
        .unwrap();
    assert!(draw(w, &mut vcx).layers.caret.is_some());
    vcx.deactivate_window();
    assert!(draw(w, &mut vcx).layers.caret.is_none());
}

/// In Reading Mode a selection across cells shows in each: the part of a
/// cell it starts or ends in, and the whole of one it runs through.
#[gpui_kit::test]
fn reading_mode_draws_the_selected_part_of_each_cell(cx: &mut TestAppContext) {
    let (w, mut vcx) = editor(cx, TABLE);
    w.update(&mut vcx, |e, _, _| {
        e.set_view_mode(ViewMode::Reading);
        e.move_to(TABLE.find("cd").unwrap(), false, false);
        e.move_to(TABLE.find("kl").unwrap(), true, false);
    })
    .unwrap();
    let p = draw(w, &mut vcx);
    let part = |line: usize, cell: usize, chars: Range<usize>| {
        let (pl, at) = row(&p, line);
        let c = &pl.cells[cell];
        let x = |n: usize| at.x + c.position(c.disp.start + n).1;
        Bounds::from_corners(
            point(x(chars.start), at.y),
            point(x(chars.end), at.y + px(LINE_H)),
        )
    };
    let whole = {
        let (pl, at) = row(&p, 4);
        let c = &pl.cells[1];
        let h = px(p.layout.geometry.height(4));
        Bounds::new(point(at.x + c.x, at.y), size(c.w, h))
    };
    assert_eq!(
        filled(&p.layers.quads, pal().selection),
        [part(4, 0, 2..4), whole, part(5, 0, 0..2)]
    );
}

/// A Diagram whose source is hidden shows the matches in it as a tint over
/// its picture: a stronger one when the current match is among them.
#[gpui_kit::test]
fn a_match_in_a_hidden_diagram_tints_its_picture(cx: &mut TestAppContext) {
    const DOC: &str =
        "go\n\n```mermaid\nflowchart TD\n    A[go one] --> B[go two]\n```\n\nend go\n";
    let (w, mut vcx) = editor(cx, DOC);
    w.update(&mut vcx, |e, _, _| e.set_view_mode(ViewMode::Reading))
        .unwrap();
    // Let its picture be drawn in the background, as `diagrams.rs` tests do.
    for _ in 0..3 {
        w.update(&mut vcx, |_, _, cx| cx.notify()).unwrap();
        vcx.run_until_parked();
        vcx.executor().advance_clock(crate::diagrams::PAUSE * 2);
        vcx.run_until_parked();
    }
    let tints = |p: &Prepaint| {
        let [(picture, _, _)] = &p.layers.images[..] else {
            panic!("one picture: {}", p.layers.images.len());
        };
        let of = |c: Rgba, alpha| filled(&p.layers.over, Hsla::from(c).opacity(alpha));
        let weak = of(pal().find_match, DIAGRAM_TINT_ALPHA);
        let strong = of(pal().find_current, DIAGRAM_CURRENT_ALPHA);
        assert!(weak.iter().chain(&strong).all(|b| b == picture));
        (weak.len(), strong.len())
    };
    assert_eq!(tints(&draw(w, &mut vcx)), (0, 0));

    let found: Vec<_> = DOC
        .match_indices("go")
        .map(|(i, m)| i..i + m.len())
        .collect();
    assert_eq!(found.len(), 4);
    w.update(&mut vcx, |e, _, _| {
        let marks = FindMarks::new(e.buffer.revision(), found.clone(), false, None);
        e.set_find_marks(e.view.id, Some(marks));
    })
    .unwrap();
    // The current match is that selected: before the Diagram, its first and
    // second, and after it.
    for (r, want) in found.iter().zip([(1, 0), (0, 1), (0, 1), (1, 0)]) {
        w.update(&mut vcx, |e, _, _| {
            e.move_to(r.start, false, false);
            e.move_to(r.end, true, false);
        })
        .unwrap();
        assert_eq!(tints(&draw(w, &mut vcx)), want, "{r:?} is current");
    }
}

/// A Mermaid flowchart far too wide for the text column, after `before`.
fn wide_diagram_doc(before: &str) -> String {
    let chain = (b'B'..=b'P')
        .map(|c| (c as char).to_string())
        .collect::<Vec<_>>()
        .join(" --> ");
    format!("{before}top\n\n```mermaid\nflowchart LR\n    A --> {chain}\n```\n\nend\n")
}

/// Wait for the Diagrams of `w`, in Reading Mode, to be drawn in the
/// background, as `diagrams.rs` tests do.
fn read_diagrams(w: WindowHandle<Editor>, vcx: &mut VisualTestContext) {
    w.update(vcx, |e, _, _| e.set_view_mode(ViewMode::Reading))
        .unwrap();
    for _ in 0..3 {
        w.update(vcx, |_, _, cx| cx.notify()).unwrap();
        vcx.run_until_parked();
        vcx.executor().advance_clock(crate::diagrams::PAUSE * 2);
        vcx.run_until_parked();
    }
}

/// The one picture drawn, and the sides it is cut off at.
fn cut_picture(p: &Prepaint) -> (Bounds<Pixels>, (Pixels, Pixels)) {
    let [(place, _, sides)] = &p.layers.images[..] else {
        panic!("one picture: {}", p.layers.images.len());
    };
    (*place, sides.expect("cut off at its sides"))
}

/// A Diagram too wide for the column is shrunk no further than
/// `MIN_SCALE`: its picture is cut off at the block's sides, has a
/// scrollbar, and scrolls sideways under the wheel.
#[gpui_kit::test]
fn a_wide_diagram_scrolls_sideways(cx: &mut TestAppContext) {
    let (w, mut vcx) = editor(cx, &wide_diagram_doc(""));
    read_diagrams(w, &mut vcx);
    let p = draw(w, &mut vcx);
    let (place, (left, right)) = cut_picture(&p);
    let natural = w
        .update(&mut vcx, |e, _, _| {
            e.diagram_looks()[0].picture.as_ref().unwrap().diagram.width
        })
        .unwrap();
    assert_eq!(
        f32::from(place.size.width),
        natural * crate::diagrams::MIN_SCALE
    );
    assert!(place.right() > right && place.left() > left, "{place:?}");
    let [wide] = p.layout.wides[..] else {
        panic!("one wide block: {:?}", p.layout.wides);
    };
    assert_eq!(wide.key.0, Sideways::Diagram);
    assert!(wide.bar.thumb.size.width < right - left);
    // In the padding under the picture, within its block.
    assert!(wide.bar.track.top() >= place.bottom() - px(1.));
    assert!(wide.bar.track.bottom() <= wide.bottom);

    let at = point(place.left() + px(10.), place.top() + px(10.));
    w.update(&mut vcx, |e, _, _| {
        e.view.layout = Some(p.layout);
        assert!(e.wheel_sideways(at, px(-50.)));
    })
    .unwrap();
    let (moved, _) = cut_picture(&draw(w, &mut vcx));
    assert_eq!(moved.left(), place.left() - px(50.));
}

/// Neon: a wide Diagram whose bottom is out of view has its scrollbar at
/// the view's bottom, as a code block's is, not out of reach.
#[gpui_kit::test]
fn a_wide_diagrams_scrollbar_stays_in_view(cx: &mut TestAppContext) {
    let (w, mut vcx) = editor(cx, &wide_diagram_doc(&"line\n\n".repeat(11)));
    read_diagrams(w, &mut vcx);
    let p = draw(w, &mut vcx);
    let (place, _) = cut_picture(&p);
    let bottom = p.layout.bounds.bottom();
    assert!(place.top() < bottom && place.bottom() > bottom, "{place:?}");
    let [wide] = p.layout.wides[..] else {
        panic!("one wide block: {:?}", p.layout.wides);
    };
    assert_eq!(wide.bar.track.bottom(), bottom);
}

/// The IME's candidate window is told to follow a composition that the
/// frame scrolled, down or sideways in a wide table, and only then.
#[gpui_kit::test]
fn a_composition_scrolled_by_the_frame_is_followed(cx: &mut TestAppContext) {
    let wide = "word ".repeat(60).trim_end().replace(' ', " | ");
    let text = format!(
        "{}\n| {wide} |\n|{}\n| {wide} |\n\nend\n",
        "line\n".repeat(200),
        "---|".repeat(60)
    );
    let (w, mut vcx) = editor(cx, &text);
    // Draw with the caret at `caret`, composing there or not. Returns
    // whether the window was told, the one thing the canvas asks of the next
    // frame here, and how far the view is scrolled.
    let mut told = |caret: usize, composing: bool| {
        w.update(&mut vcx, |e, _, _| {
            e.move_to(caret, false, false);
            e.view.marked = composing.then(|| caret..caret + 2);
        })
        .unwrap();
        vcx.update(|window, cx| window.simulate_next_frame(cx));
        let p = draw(w, &mut vcx);
        let asked = vcx.update(|window, cx| window.simulate_next_frame(cx));
        let x = p.layout.tables.first().map_or(px(0.), |t| t.scroll_x);
        (asked > 0, p.layout.scroll_y, x)
    };
    let middle = 5 * 100;
    assert_eq!(told(0, true), (false, px(0.), px(0.)), "in view already");
    let (asked, y, _) = told(middle, true);
    assert!(asked && y > px(0.), "scrolled down to it");
    assert!(!told(middle, true).0, "it stays where it is");
    let (asked, y, _) = told(0, false);
    assert!(!asked && y == px(0.), "scrolled, with nothing composed");

    // To the start of the table's last row, then along it.
    let row = text.rfind("| word").unwrap() + 2 - wide.rfind("word").unwrap();
    let last = text.rfind("word").unwrap();
    let (_, y, x) = told(row, true);
    assert_eq!(x, px(0.));
    let (asked, y2, x) = told(last, true);
    assert!(asked && y2 == y && x > px(0.), "scrolled sideways to it");
}

/// A code block scrolled sideways to the caret is cut off at its edges:
/// its text, and the selection in it, are drawn only inside its box, with a
/// fade on each side that has more; the caret shows, and the IME is told
/// that the composition moved.
#[gpui_kit::test]
fn a_code_block_scrolled_sideways_is_drawn_inside_its_box(cx: &mut TestAppContext) {
    let long = format!("let x = {};", "word_".repeat(60));
    let text = format!("para\n\n```rust\n{long}\nshort\n```\n\nend\n");
    let (w, mut vcx) = editor(cx, &text);
    let (start, end) = (text.find("let").unwrap(), text.find("short").unwrap() - 1);
    w.update(&mut vcx, |e, _, _| {
        e.move_to(end, false, false);
        e.move_to(end - 20, true, false);
        e.view.marked = Some(end - 20..end);
    })
    .unwrap();
    vcx.update(|window, cx| window.simulate_next_frame(cx));
    let p = draw(w, &mut vcx);
    let asked = vcx.update(|window, cx| window.simulate_next_frame(cx));
    assert!(asked > 0, "the composition moved sideways");
    let (pl, at) = row(&p, 3);
    let (scroll_x, shows) = pl.side.expect("it scrolls");
    assert!(scroll_x > px(0.));
    let (left, right) = (at.x - px(CODE_INSET), at.x + shows);
    // Its text is cut off at the box.
    let cuts: Vec<_> = p
        .layers
        .lines
        .iter()
        .filter(|r| r.0.y == at.y)
        .map(|r| r.3)
        .collect();
    assert!(
        !cuts.is_empty() && cuts.iter().all(|c| *c == Some((left, right))),
        "{cuts:?}"
    );
    // The selection is inside it.
    let sel = filled(&p.layers.quads, pal().selection);
    assert!(!sel.is_empty() && sel.iter().all(|b| b.left() >= left && b.right() <= right));
    // A fade on each side: the caret, at the selection's start, is short
    // of the line's end.
    let fades: Vec<_> = p
        .layers
        .over
        .iter()
        .map(|q| q.bounds)
        .filter(|b| b.top() == at.y)
        .collect();
    let mut edges: Vec<_> = fades.iter().map(|b| (b.left(), b.right())).collect();
    edges.sort_by(|a, b| f32::from(a.0).total_cmp(&f32::from(b.0)));
    assert_eq!(edges.len(), 2, "{fades:?}");
    assert!(edges[0].0 == left && edges[1].1 == right, "{fades:?}");
    let caret = p.layers.caret.as_ref().expect("a caret").bounds;
    assert!(caret.left() > left && caret.left() <= right);
    // Back at the line's start: the caret there, a fade only on the right.
    w.update(&mut vcx, |e, _, _| {
        e.view.marked = None;
        e.move_to(start, false, false);
    })
    .unwrap();
    let p = draw(w, &mut vcx);
    let (pl, at) = row(&p, 3);
    assert_eq!(pl.side.map(|s| s.0), Some(px(0.)));
    let fades: Vec<_> = p
        .layers
        .over
        .iter()
        .map(|q| q.bounds)
        .filter(|b| b.top() == at.y)
        .collect();
    assert_eq!(fades.len(), 1, "{fades:?}");
    assert_eq!(fades[0].right(), at.x + pl.side.map_or(px(0.), |s| s.1));
}

/// Neon: a scrolled fenced block's header row, its fence hidden, keeps its
/// badge unfaded: it has no text scrolled out.
#[gpui_kit::test]
fn a_scrolled_blocks_badge_is_not_faded(cx: &mut TestAppContext) {
    let long = format!("let x = {};", "word_".repeat(60));
    let text = format!("para\n\n```rust\n{long}\nshort\n```\n\nend\n");
    let (w, mut vcx) = editor(cx, &text);
    w.update(&mut vcx, |e, _, _| {
        e.move_to(text.len(), false, false);
        e.scroll_side_to((Sideways::Code, text.find("```").unwrap()), px(100.));
    })
    .unwrap();
    let p = draw(w, &mut vcx);
    let (pl, at) = row(&p, 3);
    assert_eq!(pl.side.map(|s| s.0), Some(px(100.)));
    let over_row = |y: Pixels| p.layers.over.iter().filter(|q| q.bounds.top() == y).count();
    assert_eq!(over_row(at.y), 2, "the scrolled line fades both ways");
    let (_, header) = row(&p, 2);
    assert_eq!(over_row(header.y), 0, "the header row's badge does not");
}
