//! Tests of the canvas, painted in a test window.

/// The binary search picks exactly the matches the plain filters did.
#[test]
fn finds_over_a_line_are_those_reaching_into_it() {
    let finds: Vec<_> = [0..2, 3..5, 5..6, 8..9, 12..15]
        .into_iter()
        .map(|r| (r, ()))
        .collect();
    for start in 0..16 {
        for end in start..16 {
            let got = |to_end| {
                super::finds_over(&finds, start, end, to_end)
                    .iter()
                    .map(|(r, _)| r.clone())
                    .collect::<Vec<_>>()
            };
            let want = |keep: &dyn Fn(&std::ops::Range<usize>) -> bool| {
                finds
                    .iter()
                    .map(|(r, _)| r.clone())
                    .filter(|r| keep(r))
                    .collect::<Vec<_>>()
            };
            assert_eq!(got(true), want(&|r| r.start <= end && start < r.end));
            assert_eq!(got(false), want(&|r| r.start < end && r.end > start));
        }
    }
}

#[test]
fn only_a_tint_with_area_in_view_shows() {
    use gpui_kit::{point, px, size, Bounds};
    let view = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.)));
    let at = |x: f32, y: f32, w: f32, h: f32| {
        super::tint_shows(&Bounds::new(point(px(x), px(y)), size(px(w), px(h))), &view)
    };
    assert!(at(10., 10., 20., 22.));
    assert!(at(10., 90., 20., 22.), "partly in view");
    assert!(!at(10., 120., 20., 22.), "a wrapped row below the view");
    assert!(!at(10., -40., 20., 22.), "above it");
    assert!(!at(10., 10., 0., 22.), "hidden syntax: no width");
}

use crate::{Editor, PAD};
use gpui_kit::{
    point, px, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
    WindowHandle,
};
use markaround_text::Buffer;

fn painted(cx: &mut TestAppContext, text: &str) -> (WindowHandle<Editor>, VisualTestContext) {
    let text = text.to_string();
    let w = cx.add_window(move |_, cx| {
        let mut e = Editor::open(None, cx.focus_handle());
        e.buffer = Buffer::open(text.as_bytes()).unwrap();
        e.live.reset();
        let end = e.buffer.len_bytes();
        e.move_to(end, false, false);
        e
    });
    let vcx = VisualTestContext::from_window(w.into(), cx);
    vcx.run_until_parked();
    (w, vcx)
}

/// The sideways scroll key of the table starting at byte `start`.
fn table(start: usize) -> super::BlockKey {
    (super::Sideways::Table, start)
}

/// The window point at `dx` past the text start of cell `col` on
/// `line` (or of the text area, for a line without cells), mid-line.
fn at(e: &Editor, line: usize, col: Option<usize>, dx: f32) -> Point<Pixels> {
    let l = e.view.layout.as_ref().expect("painted");
    let pl = l.lines.iter().find(|pl| pl.line == line).expect("line");
    let x = col.map_or(px(0.), |c| pl.cells[c].row_x(0));
    let g = &l.geometry;
    point(
        l.text_left + x + px(dx),
        l.bounds.top() + px(PAD + g.y_of(line) + g.height(line) / 2.) - l.scroll_y,
    )
}

#[gpui_kit::test]
fn the_image_under_a_line_is_not_its_text(cx: &mut TestAppContext) {
    use crate::LINE_H;
    use gpui_kit::EntityInputHandler as _;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("tall.png"),
        crate::images::tests_png(300, 600),
    )
    .unwrap();
    let path = dir.path().join("doc.md");
    std::fs::write(&path, "![tall](tall.png)\n\nend\n").unwrap();
    let w = cx.add_window(move |_, cx| Editor::open(Some(path), cx.focus_handle()));
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    // Paint, size the image in the background, paint again.
    for _ in 0..4 {
        w.update(&mut vcx, |_, _, cx| cx.notify()).unwrap();
        vcx.run_until_parked();
    }
    w.update(&mut vcx, |e, window, cx| {
        let g = e.geometry_rc();
        assert!(g.height(0) > 4.0 * LINE_H, "a tall line");
        // The caret's row, which scrolling keeps in view, is the text's.
        assert_eq!(g.row_h(0), LINE_H);
        assert_eq!(g.row_h(2), g.height(2));
        let l = e.view.layout.as_ref().unwrap();
        let (bounds, scroll_y, left) = (l.bounds, l.scroll_y, l.text_left);
        let at = |y: f32| point(left + px(4.0), bounds.top() + px(PAD + y) - scroll_y);
        // A click on the text row hits it; on the image, no text.
        let line = |e: &mut Editor, y| e.painted_line_at(at(y)).map(|(pl, _)| pl.line);
        assert_eq!(line(e, LINE_H / 2.0), Some(0));
        assert_eq!(line(e, LINE_H + 40.0), None);
        assert_eq!(e.char_at_point(at(LINE_H + 40.0)), None);
        // The IME candidate window goes by the text row.
        let r = e.bounds_for_range(0..1, bounds, window, cx).unwrap();
        assert_eq!(r.size.height, px(LINE_H));
    })
    .unwrap();
}

// Lines: 2 header, 3 delimiter, 4 body (right-aligned second column).
const DOC: &str = "para\n\n| aa | [bb](https://e.com) |\n|---|---:|\n| 1 | 2 |\n\nend\n";

#[gpui_kit::test]
fn clicks_on_a_rendered_table_land_in_the_cell_text(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, DOC);
    let pos = |s: &str| DOC.find(s).unwrap();
    w.update(&mut vcx, |e, _, _| {
        assert!(e.line_view(2).table.is_some());
        let mut hit = |line, col, dx| {
            let p = at(e, line, col, dx);
            e.offset_at_point(p).unwrap()
        };
        // One char into `aa`; into the link text; the padding before a
        // cell's text is its start; past the table, the last cell's end.
        assert_eq!(hit(2, Some(0), 6.0), pos("aa") + 1);
        assert_eq!(hit(2, Some(1), 6.0), pos("bb") + 1);
        assert_eq!(hit(2, Some(1), -4.0), pos("[bb"));
        assert_eq!(hit(4, Some(1), 8.4), pos("2 |") + 1);
        assert_eq!(hit(4, Some(1), 500.0), pos("2 |") + 1);
        assert_eq!(hit(4, Some(0), -100.0), pos("1 |"));
        // The delimiter row: its line start.
        assert_eq!(hit(3, None, 5.0), pos("|---"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_table_first_painted_from_its_delimiter_row_has_its_columns(cx: &mut TestAppContext) {
    // Neon: measuring columns from the delimiter row (no cells) cached
    // zero columns, and the table vanished.
    let doc = format!("{DOC}{}", "line\n".repeat(200));
    let text = doc.clone();
    let w = cx.add_window(move |_, cx| {
        let mut e = Editor::open(None, cx.focus_handle());
        e.buffer = Buffer::open(text.as_bytes()).unwrap();
        e.live.reset();
        e.move_to(e.buffer.len_bytes(), false, false);
        e.view.follow_caret = false;
        // The delimiter row (line 3) is the first line on screen.
        e.view.scroll_y = px(PAD + 3. * crate::LINE_H + 0.5);
        e
    });
    let vcx = VisualTestContext::from_window(w.into(), cx);
    vcx.run_until_parked();
    w.update(cx, |e, _, _| {
        let l = e.view.layout.as_ref().unwrap();
        assert_eq!(l.lines.first().map(|pl| pl.line), Some(3));
        let row = l.lines.iter().find(|pl| pl.line == 4).unwrap();
        assert_eq!(row.cells.len(), 2);
        assert!(row.cells.iter().all(|c| c.w > px(0.)));
    })
    .unwrap();
}

#[gpui_kit::test]
fn paging_to_a_table_row_off_screen_keeps_the_column(cx: &mut TestAppContext) {
    // Greptile: a grid row that was not painted sent the caret to its
    // first cell, whatever column it came from.
    let doc = format!("{DOC}{}", "line\n".repeat(200));
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, window, _| {
        assert!(e
            .view
            .layout
            .as_ref()
            .unwrap()
            .lines
            .iter()
            .all(|pl| pl.line != 4));
        for s in ["1 |", "2 |"] {
            let o = doc.find(s).unwrap();
            let (_, x) = super::cell_point(e, 4, o, window).unwrap();
            assert_eq!(e.offset_in_row(4, 0, x, window), o, "{s:?}");
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn links_in_cells_are_found_and_hit_tests_use_the_painted_layout(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, DOC);
    w.update(&mut vcx, |e, _, cx| {
        let p = at(e, 2, Some(1), 4.0);
        let o = e.char_at_point(p).unwrap();
        assert_eq!(e.link_at(o).as_deref(), Some("https://e.com"));
        // Neon: the space before a right-aligned link is not the link.
        assert_eq!(e.char_at_point(at(e, 2, Some(1), -2.0)), None);
        // Past a cell's text is no character.
        assert_eq!(e.char_at_point(at(e, 2, Some(0), 20.0)), None);
        // The click puts the caret in the cell, and the table stays a
        // grid for Cell Edits.
        let p = at(e, 4, Some(0), 8.4);
        e.click(p, 1, false);
        assert_eq!(e.view.caret, DOC.find("1 |").unwrap() + 1);
        assert!(e.line_view(2).table.is_some());
        // A selection across cells turns it to raw text, and the
        // current geometry changes with it. Until the next paint,
        // hit-tests still read the layout that is on screen.
        e.move_to(DOC.find("2 |").unwrap(), true, false);
        assert!(e.line_view(2).table.is_none());
        assert_eq!(e.offset_at_point(p), Some(DOC.find("1 |").unwrap() + 1));
        cx.notify();
    })
    .unwrap();
    // Painted again, the same point is on the raw line instead.
    vcx.run_until_parked();
    w.update(&mut vcx, |e, _, _| {
        let l = e.view.layout.as_ref().unwrap();
        assert!(l.lines.iter().all(|pl| pl.cells.is_empty()));
    })
    .unwrap();
}

#[gpui_kit::test]
fn ime_bounds_on_the_caret_row_are_in_their_own_cell(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, DOC);
    w.update(&mut vcx, |e, _, cx| {
        e.move_to(DOC.find("aa").unwrap(), false, false);
        cx.notify();
    })
    .unwrap();
    vcx.run_until_parked();
    w.update(&mut vcx, |e, window, _| {
        let pl = e
            .view
            .layout
            .as_ref()
            .unwrap()
            .lines
            .iter()
            .find(|l| l.line == 4);
        let (one, two) = {
            let pl = pl.unwrap();
            (pl.cells[0].row_x(0), pl.cells[1].row_x(0))
        };
        // The caret is in the header's first cell; the body row isn't
        // the caret's row.
        let b = DOC.find("2 |").unwrap();
        assert_eq!(super::cell_point(e, 4, b, window), Some((0, two)));
        let l = e
            .view
            .layout
            .as_ref()
            .unwrap()
            .lines
            .iter()
            .find(|l| l.line == 2);
        let link = l.unwrap().cells[1].row_x(0);
        let at_b = DOC.find("[bb]").unwrap();
        assert_eq!(
            super::cell_point(e, 2, at_b, window),
            Some((0, link)),
            "not the caret's cell"
        );
        assert_eq!(
            super::cell_point(e, 4, DOC.find("1 |").unwrap(), window),
            Some((0, one))
        );
    })
    .unwrap();
}

/// A 1000-row table: typing in a cell re-measures only its row, and the
/// widths are those of measuring everything.
#[gpui_kit::test]
fn an_edit_re_measures_only_its_row(cx: &mut TestAppContext) {
    let mut doc = String::from("| a | b | c | d | e |\n|---|---|---|---|---|\n");
    for i in 0..1000 {
        doc.push_str(&format!(
            "| {i} | **x{i}** | `c` | dd | {} |\n",
            "e".repeat(i % 7)
        ));
    }
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, window, _| {
        let at = doc.find("| 500 |").unwrap() + 5;
        e.move_to(at, false, false);
        let row = |e: &mut Editor| e.line_view(502).table.unwrap();
        let r = row(e);
        super::table_columns(e, &r, window);
        for typed in ["9", "9999999", " "] {
            let before = e.live.rows_measured;
            e.insert(typed, false);
            let r = row(e);
            let fast = super::table_columns(e, &r, window);
            assert!(e.live.rows_measured - before <= 1, "{typed:?}");
            e.live.row_widths.clear();
            e.live.col_widths.clear();
            assert_eq!(super::table_columns(e, &r, window), fast, "{typed:?}");
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_click_in_a_missing_cell_puts_the_caret_there(cx: &mut TestAppContext) {
    let doc = "| a | b |\n|---|---|\n| 1\n\nend\n";
    let (w, mut vcx) = painted(cx, doc);
    w.update(&mut vcx, |e, _, cx| {
        let p = at(e, 2, Some(1), 2.0);
        e.click(p, 1, false);
        let c = e.cell_cursor().unwrap();
        assert_eq!((c.row, c.col), (1, 1));
        e.insert("2", true);
        assert_eq!(e.buffer.text(), "| a | b |\n|---|---|\n| 1| 2 \n\nend\n");
        // A click in a cell that is there needs no help.
        cx.notify();
    })
    .unwrap();
    vcx.run_until_parked();
    w.update(&mut vcx, |e, _, _| {
        let p = at(e, 2, Some(0), 2.0);
        e.click(p, 1, false);
        let c = e.cell_cursor().unwrap();
        assert_eq!((c.row, c.col), (1, 0));
    })
    .unwrap();
}

// Lines: 2 header, 3 delimiter, 4-6 body rows 1-3.
const GRID: &str = "para\n\n| h | i |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n| 5 | 6 |\n\nend\n";

/// The table's rows, as their cells' text.
fn rows(text: &str) -> Vec<Vec<String>> {
    let start = text.find('|').unwrap();
    let end = text.rfind('|').unwrap() + 1;
    let t = markaround_table::Table::parse(text.get(start..end).unwrap()).unwrap();
    (0..t.rows())
        .map(|r| (0..t.cols()).map(|c| t.cell(r, c).unwrap()).collect())
        .collect()
}

/// Paint again (after an edit made in a test, which drops the layout).
fn redraw(w: WindowHandle<Editor>, vcx: &mut VisualTestContext) {
    w.update(vcx, |_, _, cx| cx.notify()).unwrap();
    vcx.run_until_parked();
}

/// Hover over the table so its chrome shows, and return where `ch` is.
fn chrome(
    w: WindowHandle<Editor>,
    vcx: &mut VisualTestContext,
    ch: super::Chrome,
) -> Point<Pixels> {
    redraw(w, vcx);
    let over = w.update(vcx, |e, _, _| at(e, 4, Some(0), 2.0)).unwrap();
    vcx.simulate_mouse_move(over, None, Modifiers::none());
    vcx.run_until_parked();
    w.update(vcx, |e, _, _| {
        assert_eq!(e.view.table_hover, Some(2), "the pointer is over the table");
        assert!(e.view.layout.as_ref().unwrap().tables[0].shown);
        let l = e.view.layout.as_ref().unwrap();
        let b = l.tables.iter().find(|b| b.lines.start == 2).unwrap();
        b.chrome
            .iter()
            .find(|(c, _)| *c == ch)
            .unwrap_or_else(|| panic!("{ch:?} is shown"))
            .1
            .center()
    })
    .unwrap()
}

#[gpui_kit::test]
fn grips_show_on_hover_and_drag_rows_and_columns(cx: &mut TestAppContext) {
    use super::Chrome;
    let (w, mut vcx) = painted(cx, GRID);
    // Nothing shows until the pointer comes near.
    w.update(&mut vcx, |e, _, _| {
        let b = &e.view.layout.as_ref().unwrap().tables[0];
        assert!(!b.shown);
        // Yet laid out: a click that beats the hover repaint lands.
        assert!(!b.chrome.is_empty());
    })
    .unwrap();
    let grip = chrome(w, &mut vcx, Chrome::RowGrip(1));
    w.update(&mut vcx, |e, _, _| {
        let b = &e.view.layout.as_ref().unwrap().tables[0];
        let kinds: Vec<_> = b.chrome.iter().map(|c| c.0).collect();
        assert_eq!(
            kinds,
            [
                Chrome::RowGrip(1),
                Chrome::RowGrip(2),
                Chrome::RowGrip(3),
                Chrome::ColGrip(0),
                Chrome::ColGrip(1),
                Chrome::AddRow,
                Chrome::AddCol,
            ]
        );
    })
    .unwrap();
    // A click on a row grip selects the row.
    vcx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        let s = e.view.cell_sel.clone().expect("the row is selected");
        assert_eq!((s.rows(), s.cols()), (1..2, 0..2));
    })
    .unwrap();
    // Dragged to the last row, it moves there: one undo step.
    let to = w
        .update(&mut vcx, |e, _, _| at(e, 6, Some(0), 2.0))
        .unwrap();
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    w.update(&mut vcx, |e, _, _| {
        let text = e.buffer.text();
        assert_eq!(
            rows(&text),
            [["h", "i"], ["3", "4"], ["5", "6"], ["1", "2"]]
        );
        assert!(text.starts_with("para\n\n|") && text.ends_with("|\n\nend\n"));
        let s = e
            .view
            .cell_sel
            .clone()
            .expect("the moved row stays selected");
        assert_eq!(s.rows(), 3..4);
        e.undo();
        assert_eq!(e.buffer.text(), GRID);
    })
    .unwrap();
    // A column grip moves its column, the same way.
    let grip = chrome(w, &mut vcx, Chrome::ColGrip(1));
    vcx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
    let to = w
        .update(&mut vcx, |e, _, _| at(e, 4, Some(0), 0.0))
        .unwrap();
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(
            rows(&e.buffer.text()),
            [["i", "h"], ["2", "1"], ["4", "3"], ["6", "5"]]
        );
        e.undo();
        assert_eq!(e.buffer.text(), GRID);
    })
    .unwrap();
    // A grip released where it started moves nothing.
    let grip = chrome(w, &mut vcx, Chrome::RowGrip(2));
    vcx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(grip, MouseButton::Left, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(e.buffer.text(), GRID);
        assert!(!e.buffer.is_dirty());
    })
    .unwrap();
}

#[gpui_kit::test]
fn plus_buttons_append_a_row_and_a_column(cx: &mut TestAppContext) {
    use super::Chrome;
    let (w, mut vcx) = painted(cx, GRID);
    let add = chrome(w, &mut vcx, Chrome::AddRow);
    vcx.simulate_click(add, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        let text = e.buffer.text();
        assert_eq!(rows(&text).len(), 5);
        assert_eq!(rows(&text)[4], ["", ""]);
        // One insertion after the last row: no rewrite.
        assert_eq!(text, GRID.replace("| 6 |\n", "| 6 |\n|   |   |\n"));
        assert_eq!(e.cell_cursor().map(|c| (c.row, c.col)), Some((4, 0)));
        e.undo();
        assert_eq!(e.buffer.text(), GRID);
    })
    .unwrap();
    let add = chrome(w, &mut vcx, Chrome::AddCol);
    vcx.simulate_click(add, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(
            rows(&e.buffer.text()),
            [
                ["h", "i", ""],
                ["1", "2", ""],
                ["3", "4", ""],
                ["5", "6", ""]
            ]
        );
        assert_eq!(e.cell_cursor().map(|c| (c.row, c.col)), Some((0, 2)));
        e.undo();
        assert_eq!(e.buffer.text(), GRID);
    })
    .unwrap();
}

#[gpui_kit::test]
fn dragging_across_cells_selects_a_block_that_delete_clears(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, GRID);
    let (from, to) = w
        .update(&mut vcx, |e, _, _| {
            (at(e, 4, Some(0), 2.0), at(e, 5, Some(1), 2.0))
        })
        .unwrap();
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    w.update(&mut vcx, |e, _, _| {
        let s = e.view.cell_sel.clone().expect("a block of cells");
        assert_eq!((s.rows(), s.cols()), (1..3, 0..2));
        // Still a grid: no text selection reaches out of a cell.
        assert!(e.sel().is_empty());
        assert!(e.line_view(4).table.is_some());
    })
    .unwrap();
    vcx.simulate_keystrokes("delete");
    w.update(&mut vcx, |e, _, _| {
        let text = e.buffer.text();
        assert_eq!(rows(&text), [["h", "i"], ["", ""], ["", ""], ["5", "6"]]);
        // Cell Edits: only the two rows changed.
        assert_eq!(
            text,
            GRID.replace("| 1 | 2 |", "|   |   |")
                .replace("| 3 | 4 |", "|   |   |")
        );
        e.undo();
        assert_eq!(e.buffer.text(), GRID, "one undo step");
    })
    .unwrap();
    // Back in the cell it started in, the drag selects text again.
    redraw(w, &mut vcx);
    let back = w
        .update(&mut vcx, |e, _, _| at(e, 4, Some(0), 20.0))
        .unwrap();
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(back, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(back, MouseButton::Left, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        assert!(e.view.cell_sel.is_none());
        assert_eq!(e.selected_text(), "1");
    })
    .unwrap();
    // Neon: text selected in the first cell, then a block, then back:
    // the text selection starts where the press was, and while the
    // block is selected the caret is in its head cell.
    redraw(w, &mut vcx);
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(back, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        let s = e.view.cell_sel.clone().expect("a block of cells");
        assert_eq!((s.anchor, s.head), ((1, 0), (2, 1)));
        assert_eq!(e.cell_cursor().map(|c| (c.row, c.col)), Some((2, 1)));
    })
    .unwrap();
    vcx.simulate_mouse_move(back, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(back, MouseButton::Left, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        assert!(e.view.cell_sel.is_none());
        assert_eq!(e.selected_text(), "1");
    })
    .unwrap();
}

/// The window rect of `ch` in the table starting on `line`, laid out
/// whether shown or not.
fn chrome_rect(
    w: WindowHandle<Editor>,
    vcx: &mut VisualTestContext,
    line: usize,
    ch: super::Chrome,
) -> gpui_kit::Bounds<Pixels> {
    w.update(vcx, |e, _, _| {
        let l = e.view.layout.as_ref().unwrap();
        let b = l.tables.iter().find(|b| b.lines.start == line).unwrap();
        b.chrome.iter().find(|(c, _)| *c == ch).unwrap().1
    })
    .unwrap()
}

#[gpui_kit::test]
fn chrome_does_not_take_clicks_from_the_lines_around_the_table(cx: &mut TestAppContext) {
    use super::Chrome;
    // Lines: 0 heading, 1 header, 2 delimiter, 3 body, 4 a task.
    let doc = "# A heading over the table\n| h | i |\n|---|---|\n| 1 | 2 |\n- [ ] a task whose text runs under the plus button\n\nend\n";
    let (w, mut vcx) = painted(cx, doc);
    w.update(&mut vcx, |e, _, _| {
        assert!(e.line_view(1).table.is_some());
        assert!(e.line_view(4).table.is_none());
        assert_eq!(e.view.layout.as_ref().unwrap().tables[0].lines, 1..4);
    })
    .unwrap();
    // Where the `+` under the table and the first column's grip would
    // be, over the task's text and the heading's: they are left out.
    let (add, grip) = w
        .update(&mut vcx, |e, _, _| {
            let b = &e.view.layout.as_ref().unwrap().tables[0];
            let kinds: Vec<_> = b.chrome.iter().map(|c| c.0).collect();
            assert_eq!(kinds, [Chrome::RowGrip(1), Chrome::AddCol]);
            let (x0, x1) = b.cols[0];
            (
                point((b.left + b.right) / 2., b.bottom + px(9.)),
                point((x0 + x1) / 2., b.top - px(5.5)),
            )
        })
        .unwrap();
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(e.painted_line_at(add).map(|(pl, _)| pl.line), Some(4));
        assert!(e.char_at_point(add).is_some());
        assert_eq!(e.chrome_at(add), None);
        assert_eq!(e.painted_line_at(grip).map(|(pl, _)| pl.line), Some(0));
        assert_eq!(e.chrome_at(grip), None);
    })
    .unwrap();
    vcx.simulate_mouse_move(add, None, Modifiers::none());
    vcx.simulate_click(add, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(e.buffer.text(), doc, "no row appended");
        assert_eq!(
            e.buffer.line_of(e.view.caret),
            4,
            "the caret is in the task"
        );
        // Off the task, so its checkbox is drawn.
        e.move_to(e.buffer.len_bytes(), false, false);
    })
    .unwrap();
    // The checkbox, at the height of the `+` button, toggles.
    redraw(w, &mut vcx);
    let check = w
        .update(&mut vcx, |e, _, _| {
            (0..200)
                .map(|x| point(add.x - px(x as f32), add.y))
                .find(|&p| e.task_at_point(p).is_some())
                .expect("the checkbox")
        })
        .unwrap();
    vcx.simulate_mouse_move(check, None, Modifiers::none());
    vcx.simulate_click(check, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(e.buffer.text(), doc.replace("- [ ]", "- [x]"));
        e.undo();
    })
    .unwrap();
    // A click on the heading where the grip would be is the heading's.
    redraw(w, &mut vcx);
    vcx.simulate_mouse_move(grip, None, Modifiers::none());
    vcx.simulate_click(grip, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        assert!(e.view.cell_sel.is_none(), "no column selected");
        assert_eq!(
            e.buffer.line_of(e.view.caret),
            0,
            "the caret is in the heading"
        );
        assert_eq!(e.buffer.text(), doc);
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_click_on_the_plus_before_the_hover_repaint_still_lands(cx: &mut TestAppContext) {
    use super::Chrome;
    let (w, mut vcx) = painted(cx, GRID);
    let add = chrome_rect(w, &mut vcx, 2, Chrome::AddRow).center();
    w.update(&mut vcx, |e, _, _| {
        assert!(!e.view.layout.as_ref().unwrap().tables[0].shown);
    })
    .unwrap();
    // Over the blank line after the table: no text there to yield to.
    vcx.simulate_click(add, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(rows(&e.buffer.text()).len(), 5);
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_grip_drag_drops_nothing_once_the_caret_leaves_its_table(cx: &mut TestAppContext) {
    use super::Chrome;
    let doc = format!("{GRID}\n| x | y |\n|---|---|\n| 7 | 8 |\n| 9 | 0 |\n| a | b |\n");
    let (w, mut vcx) = painted(cx, &doc);
    let grip = chrome(w, &mut vcx, Chrome::RowGrip(1));
    vcx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
    let to = w
        .update(&mut vcx, |e, _, _| at(e, 6, Some(0), 2.0))
        .unwrap();
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    // Mid-drag, the keyboard moves the caret into the other table.
    w.update(&mut vcx, |e, _, _| {
        let at = doc.find("| 7").unwrap() + 3;
        e.move_to(at, false, false);
        assert_eq!(e.cell_cursor().map(|c| c.lines.start), Some(10));
    })
    .unwrap();
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(e.buffer.text(), doc, "neither table moved a row");
        assert!(!e.buffer.is_dirty());
    })
    .unwrap();
}

/// Reading Mode: a drag or Shift+arrows across cells select text, not
/// cells, and Copy copies it; so does Select All. Tables stay grids.
#[gpui_kit::test]
fn reading_mode_selects_text_across_cells_to_copy(cx: &mut TestAppContext) {
    cx.update(crate::bind_editor_keys);
    let (w, mut vcx) = painted(cx, GRID);
    w.update(&mut vcx, |e, _, _| e.toggle_reading_mode())
        .unwrap();
    redraw(w, &mut vcx);
    let (from, to) = w
        .update(&mut vcx, |e, _, _| {
            (at(e, 4, Some(0), 0.0), at(e, 5, Some(1), 0.0))
        })
        .unwrap();
    vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    vcx.run_until_parked();
    let selected = w
        .update(&mut vcx, |e, _, _| {
            assert!(e.view.cell_sel.is_none(), "no block of cells");
            assert!(e.line_view(4).table.is_some(), "still a grid");
            e.selected_text()
        })
        .unwrap();
    assert_eq!(selected, "1 | 2 |\n| 3 | ");
    vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    let copied = vcx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some(selected.as_str()));
    // Shift+arrows from a cell extend the text selection too.
    w.update(&mut vcx, |e, _, _| {
        let p = GRID.find('1').unwrap();
        e.move_to(p, false, false);
    })
    .unwrap();
    vcx.simulate_keystrokes("shift-down shift-right");
    w.update(&mut vcx, |e, _, _| {
        assert!(e.view.cell_sel.is_none());
        assert_eq!(e.selected_text(), "1 | 2 |\n| 3");
    })
    .unwrap();
    vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a cmd-c"
    } else {
        "ctrl-a ctrl-c"
    });
    let copied = vcx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some(GRID));
    w.update(&mut vcx, |e, _, _| assert_eq!(e.buffer.text(), GRID))
        .unwrap();
}

/// A read-only Document's tables show no grips or `+` buttons.
#[gpui_kit::test]
fn a_read_only_table_has_no_chrome(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, GRID);
    w.update(&mut vcx, |e, _, _| {
        e.read_only = Some("read-only".into());
        let p = GRID.find('1').unwrap();
        e.move_to(p, false, false);
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        let t = &e.view.layout.as_ref().unwrap().tables[0];
        assert!(t.chrome.is_empty());
    })
    .unwrap();
}

// Lines: 2 header, 3 delimiter, 4-5 body.
const WRAPS: &str = "para\n\n| a | text | r |\n|---|:-:|---:|\n\
    | 1 | one two three four five six seven eight nine ten eleven twelve thirteen \
    fourteen fifteen sixteen seventeen eighteen nineteen twenty | end |\n\
    | x | up<br>mid<BR/>**low** | z |\n\nend\n";

/// A table too wide for the text column however it is wrapped.
fn wide_doc() -> String {
    let row = |s: &str| format!("|{}\n", format!(" {s} |").repeat(12));
    format!(
        "para\n\n{}{}{}\nend\n",
        row("heading"),
        row("---"),
        row("unbreakables")
    )
}

fn line_of(e: &Editor, line: usize) -> &super::PaintedLine {
    let l = e.view.layout.as_ref().expect("painted");
    l.lines.iter().find(|pl| pl.line == line).expect("line")
}

/// The window point just right of x `x` on row `row` of `line`.
fn on_row(e: &Editor, line: usize, row: usize, x: Pixels) -> Point<Pixels> {
    let l = e.view.layout.as_ref().expect("painted");
    let y = l.geometry.y_of(line) + crate::LINE_H * (row as f32 + 0.5);
    point(
        l.text_left + x + px(1.),
        l.bounds.top() + px(PAD + y) - l.scroll_y,
    )
}

#[gpui_kit::test]
fn a_long_cell_wraps_and_its_row_grows(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, WRAPS);
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, window, _| {
        let width = e.view.column.width;
        let t = &e.view.layout.as_ref().unwrap().tables[0];
        assert!(f32::from(t.right - t.left) <= width + 0.5);
        assert!(t.bar.is_none(), "it fits");
        let pl = line_of(e, 4);
        let n = pl.cells[1].rows.count();
        assert!(n > 1, "the long cell wraps");
        assert_eq!(pl.row_count(), n);
        let g = &e.view.layout.as_ref().unwrap().geometry;
        assert_eq!(g.height(4), crate::LINE_H * n as f32);
        assert_eq!(g.height(2), crate::LINE_H);
        // Each row of the middle column is centred by itself.
        for (i, _, r) in pl.cells[1].rows.iter() {
            let text = r.x_for_index(r.text.trim_end().len());
            let left = pl.cells[1].row_x(i) - pl.cells[1].x;
            let right = pl.cells[1].w - left - text;
            assert!((left - right).abs() < px(1.), "row {i}: {left} {right}");
        }
        // Every character of it: where it is drawn is where a click
        // finds it, and where the IME is told it is.
        let from = WRAPS.find("one two").unwrap();
        // (GPUI takes a click anywhere on a line's last character for
        // its end.)
        let to = WRAPS.find("y | end").unwrap();
        for o in from..to {
            let (row, x) = super::cell_point(e, 4, o, window).unwrap();
            let p = on_row(e, 4, row, x);
            assert_eq!(e.offset_at_point(p), Some(o), "at {o}");
            assert_eq!(e.char_at_point(p), Some(o), "at {o}");
        }
        // Below the shorter cells' text is no character; a click there
        // is still in the cell.
        let x = line_of(e, 4).cells[0].row_x(0);
        let p = on_row(e, 4, 1, x);
        assert_eq!(e.char_at_point(p), None);
        assert_eq!(e.offset_at_point(p), WRAPS.find("1 |"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn up_and_down_go_by_row_inside_a_cell(cx: &mut TestAppContext) {
    cx.update(crate::bind_editor_keys);
    let (w, mut vcx) = painted(cx, WRAPS);
    let place = |e: &mut Editor, window: &gpui_kit::Window| {
        let line = e.buffer.line_of(e.view.caret);
        let col = e.cell_cursor().map(|c| c.col);
        (line, e.point_at(line, e.view.caret, window).0, col)
    };
    let n = w
        .update(&mut vcx, |e, window, cx| {
            window.focus(&e.view.focus, cx);
            let header = WRAPS.find("text").unwrap();
            e.move_to(header, false, false);
            e.cell_rows(4, 1, window)
        })
        .unwrap();
    redraw(w, &mut vcx);
    for row in 0..n {
        vcx.simulate_keystrokes("down");
        let at = w.update(&mut vcx, |e, window, _| place(e, window)).unwrap();
        assert_eq!(at, (4, row, Some(1)));
    }
    vcx.simulate_keystrokes("down");
    let at = w.update(&mut vcx, |e, window, _| place(e, window)).unwrap();
    assert_eq!((at.0, at.2), (5, Some(1)));
    for row in (0..n).rev() {
        vcx.simulate_keystrokes("up");
        let at = w.update(&mut vcx, |e, window, _| place(e, window)).unwrap();
        assert_eq!(at, (4, row, Some(1)));
    }
    vcx.simulate_keystrokes("up");
    w.update(&mut vcx, |e, window, _| {
        assert_eq!(place(e, window), (2, 0, Some(1)));
        assert_eq!(e.buffer.text(), WRAPS);
    })
    .unwrap();
}

#[gpui_kit::test]
fn br_breaks_a_cells_line_except_where_the_caret_is(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, WRAPS);
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, window, _| {
        let pl = line_of(e, 5);
        let c = &pl.cells[1];
        let rows: Vec<&str> = c.rows.iter().map(|(_, _, r)| r.text.as_ref()).collect();
        assert_eq!(rows, ["up", "mid", "low"]);
        assert_eq!(e.geometry_rc().height(5), 3. * crate::LINE_H);
        for (row, s) in ["up", "mid", "low"].into_iter().enumerate() {
            let o = WRAPS.find(s).unwrap();
            let (r, x) = super::cell_point(e, 5, o, window).unwrap();
            assert_eq!(r, row, "{s}");
            assert_eq!(e.char_at_point(on_row(e, 5, r, x)), Some(o), "{s}");
        }
        // In the cell beside it, it still breaks.
        e.move_to(WRAPS.find("x | up").unwrap(), false, false);
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(line_of(e, 5).cells[1].rows.count(), 3);
        e.move_to(WRAPS.find("mid").unwrap(), false, false);
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        let pl = line_of(e, 5);
        let shown = pl.view.display.get(pl.cells[1].disp.clone()).unwrap();
        assert!(shown.starts_with("up<br>mid<BR/>"), "{shown:?}");
        assert_eq!(pl.cells[1].rows.count(), 1);
        assert_eq!(e.buffer.text(), WRAPS);
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_wide_table_scrolls_sideways_to_the_caret(cx: &mut TestAppContext) {
    let doc = wide_doc();
    let (w, mut vcx) = painted(cx, &doc);
    redraw(w, &mut vcx);
    let table = |e: &Editor| {
        let t = &e.view.layout.as_ref().unwrap().tables[0];
        (t.scroll_x, t.max_x, t.bar.is_some())
    };
    w.update(&mut vcx, |e, _, cx| {
        let (x, max, bar) = table(e);
        assert_eq!(x, px(0.));
        assert!(max > px(100.) && bar);
        // To the end of the last cell.
        let o = doc.rfind("unbreakables").unwrap() + "unbreakables".len();
        e.move_to(o, false, false);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, window, cx| {
        let (x, max, _) = table(e);
        assert!(x > max - px(60.) && x <= max, "{x} of {max}");
        let (_, at) = super::cell_point(e, 4, e.view.caret, window).unwrap();
        assert!(at > px(0.) && at < px(e.view.column.width), "{at}");
        // A click goes by what shows.
        let p = on_row(e, 4, 0, at - px(3.));
        assert!(e.offset_at_point(p).unwrap() > doc.rfind("unbreak").unwrap());
        // Typing above the table keeps it where it is.
        e.replace_raw(0..0, "new\n\n", true);
        cx.notify();
    })
    .unwrap();
    let was = w.update(&mut vcx, |e, _, _| table(e).0).unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, cx| {
        assert_eq!(table(e).0, was, "held across the edit");
        let o = e.buffer.text().find("heading").unwrap();
        e.move_to(o, false, false);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| assert_eq!(table(e).0, px(0.)))
        .unwrap();
}

#[gpui_kit::test]
fn the_wheel_and_the_bar_scroll_a_wide_table(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, ScrollEvent};
    let doc = wide_doc();
    let (w, mut vcx) = painted(cx, &doc);
    redraw(w, &mut vcx);
    let state = |e: &Editor| {
        let l = e.view.layout.as_ref().unwrap();
        (l.tables[0].scroll_x, l.scroll_y)
    };
    let over = w
        .update(&mut vcx, |e, _, _| on_row(e, 4, 0, px(60.)))
        .unwrap();
    let wheel = |vcx: &mut VisualTestContext, x: f32, y: f32, shift: bool| {
        vcx.simulate_event(ScrollEvent {
            position: over,
            delta: ScrollDelta::Pixels(point(px(x), px(y))),
            modifiers: if shift {
                Modifiers::shift()
            } else {
                Modifiers::none()
            },
            ..Default::default()
        });
        redraw(w, vcx);
        w.update(vcx, |e, _, _| state(e)).unwrap()
    };
    assert_eq!(wheel(&mut vcx, -30., -2., false), (px(30.), px(0.)));
    assert_eq!(wheel(&mut vcx, 0., -20., true), (px(50.), px(0.)));
    assert_eq!(wheel(&mut vcx, 500., 0., false), (px(0.), px(0.)));
    // Drag the thumb to the end, the pointer leaving the bar.
    let (thumb, room, max) = w
        .update(&mut vcx, |e, _, _| {
            let t = &e.view.layout.as_ref().unwrap().tables[0];
            let bar = t.bar.unwrap();
            let room = t.right - t.left - bar.thumb.size.width;
            (bar.thumb.center(), room, t.max_x)
        })
        .unwrap();
    vcx.simulate_mouse_down(thumb, MouseButton::Left, Modifiers::none());
    let half = point(thumb.x + room / 2., thumb.y + px(40.));
    vcx.simulate_mouse_move(half, MouseButton::Left, Modifiers::none());
    redraw(w, &mut vcx);
    let x = w.update(&mut vcx, |e, _, _| state(e).0).unwrap();
    assert!((x - max / 2.).abs() < px(1.), "{x} of {max}");
    let end = point(thumb.x + room * 2., thumb.y);
    vcx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(state(e).0, max);
        assert!(e.side_bar_drag.is_none());
        assert_eq!(e.view.caret, doc.len(), "the press was the bar's");
        assert!(e.sel().is_empty());
    })
    .unwrap();
    // A press left of the thumb goes back a page.
    let track = w
        .update(&mut vcx, |e, _, _| {
            let t = &e.view.layout.as_ref().unwrap().tables[0];
            point(t.left + px(3.), t.bar.unwrap().thumb.center().y)
        })
        .unwrap();
    vcx.simulate_click(track, Modifiers::none());
    redraw(w, &mut vcx);
    let x = w.update(&mut vcx, |e, _, _| state(e).0).unwrap();
    assert!(x < max);
}

#[gpui_kit::test]
fn what_is_scrolled_out_of_a_wide_table_is_not_hit(cx: &mut TestAppContext) {
    use super::Chrome;
    let doc = wide_doc();
    let (w, mut vcx) = painted(cx, &doc);
    redraw(w, &mut vcx);
    let start = doc.find('|').unwrap();
    w.update(&mut vcx, |e, _, _| {
        // Two turns of the wheel before a paint add up.
        let p = on_row(e, 4, 0, px(60.));
        assert!(e.wheel_sideways(p, px(-300.)));
        assert!(e.wheel_sideways(p, px(-2.)));
        assert_eq!(e.scrolled_to(table(start)), px(302.));
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        let width = px(e.view.column.width);
        let shown: Vec<usize> = {
            let cells = &line_of(e, 4).cells;
            let shows = |c: &super::PaintedCell| c.x + c.w > px(0.) && c.x < width;
            (0..cells.len()).filter(|&i| shows(&cells[i])).collect()
        };
        let (first, last) = (shown[0], shown[shown.len() - 1]);
        assert!(first > 0 && last < 11, "{shown:?}");
        // Beside the table: no character, and the caret goes to the
        // nearest column that shows.
        for (x, col) in [(width + px(30.), last), (px(-30.), first)] {
            let p = on_row(e, 4, 0, x);
            assert_eq!(e.char_at_point(p), None);
            assert_eq!(e.table_col_at_point(p), Some(col));
            let o = e.offset_at_point(p).unwrap();
            e.move_to(o, false, false);
            assert_eq!(e.cell_cursor().unwrap().col, col);
            // A dragged column drops there too.
            let t = &e.view.layout.as_ref().unwrap().tables[0];
            assert_eq!(t.drop_at(crate::structure::Axis::Col, p), Some(col));
        }
        let t = &e.view.layout.as_ref().unwrap().tables[0];
        let grips = t
            .chrome
            .iter()
            .filter(|c| matches!(c.0, Chrome::ColGrip(_)));
        assert!(grips.count() <= shown.len());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_deleted_tables_sideways_scroll_goes_with_it(cx: &mut TestAppContext) {
    let one = wide_doc();
    let (w, mut vcx) = painted(cx, &format!("{one}\n{one}"));
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        let a = one.find('|').unwrap();
        let b = one.len() + 1 + a;
        // The later table first: the order they were scrolled in is not
        // the order they are in.
        e.scroll_side_to(table(b), px(20.));
        e.scroll_side_to(table(a), px(50.));
        e.replace_raw(a..b, "", true);
        assert_eq!(e.scrolled_to(table(a)), px(20.));
        assert_eq!(e.view.side_scrolls.at.len(), 1);
        // Nor does it pass to a table that was not scrolled.
        e.undo();
        e.scroll_side_to(table(b), px(0.));
        e.scroll_side_to(table(a), px(50.));
        for over in ["", "x"] {
            e.replace_raw(a..b, over, true);
            assert!(
                e.scrolled_to(table(a)) == px(0.) && e.view.side_scrolls.at.is_empty(),
                "{over:?}"
            );
            e.undo();
            e.scroll_side_to(table(a), px(50.));
        }
        // Its header edited, or the table written anew, it keeps it.
        let header = e.buffer.slice(a..a + 9).unwrap();
        e.replace_raw(a..a + 9, &format!("{header}s"), true);
        assert_eq!(e.scrolled_to(table(a)), px(50.));
        e.replace_raw(0..0, "above\n\n", true);
        assert_eq!(e.scrolled_to(table(a + 7)), px(50.));
    })
    .unwrap();
}

#[gpui_kit::test]
fn moving_into_a_table_last_painted_as_text_keeps_the_column(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, DOC);
    let pos = |s: &str| DOC.find(s).unwrap();
    w.update(&mut vcx, |e, _, cx| {
        e.move_to(pos("1 |"), false, false);
        e.move_to(pos("2 |"), true, false);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, window, _| {
        assert!(line_of(e, 4).cells.is_empty(), "painted as text");
        e.move_to(DOC.len(), false, false);
        let (_, x) = super::cell_point(e, 4, pos("2 |"), window).unwrap();
        assert_eq!(e.offset_in_row(4, 0, x, window), pos("2 |"));
    })
    .unwrap();
}

/// Reading Mode: a plain click follows a link (with the opener the
/// test platform's stub), a checkbox click changes nothing, and
/// tables show no grips or `+` buttons.
const CODE: &str = "intro\n\n```rust\r\nfn a() {}\r\n```\r\n\nend\n";

/// Hover over the fenced block in CODE and return its copy button.
fn copy_button(w: WindowHandle<Editor>, vcx: &mut VisualTestContext) -> Point<Pixels> {
    redraw(w, vcx);
    let over = w.update(vcx, |e, _, _| at(e, 3, None, 4.0)).unwrap();
    vcx.simulate_mouse_move(over, None, Modifiers::none());
    vcx.run_until_parked();
    w.update(vcx, |e, _, _| {
        assert_eq!(
            e.view.code_hover,
            Some((CODE.find("```").unwrap(), super::CodeHit::Block))
        );
        let l = e.view.layout.as_ref().unwrap();
        assert_eq!(l.code_boxes.len(), 1);
        l.code_boxes[0]
            .button
            .expect("the header row is painted")
            .center()
    })
    .unwrap()
}

#[gpui_kit::test]
fn the_copy_button_copies_the_code_and_leaves_the_document(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, CODE);
    let (rev, caret) = w
        .update(&mut vcx, |e, _, _| {
            // Away from the caret the header row hides its fence and
            // shows the badge; the closing fence's row is padding.
            let head = e.line_view(2);
            assert_eq!(head.display, "");
            assert_eq!(head.fence.unwrap().badge.as_deref(), Some("rust"));
            assert_eq!(e.line_view(4).display, "");
            (e.buffer.revision(), e.view.caret)
        })
        .unwrap();
    let button = copy_button(w, &mut vcx);
    vcx.simulate_click(button, Modifiers::none());
    assert_eq!(
        vcx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("fn a() {}\r\n"),
        "the code between the fences, line endings as in the file"
    );
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(e.view.caret, caret, "the caret stays");
        assert_eq!(e.buffer.revision(), rev);
        assert_eq!(e.buffer.text(), CODE);
        assert!(!e.buffer.is_dirty());
        assert!(e.code_copied.is_some(), "the button says Copied");
        // Assistive technology reads the Document's own text.
        let text: String = e
            .a11y_tree()
            .runs
            .runs
            .iter()
            .map(|r| r.text.as_str())
            .collect();
        assert!(text.contains("```rust"), "{text:?}");
    })
    .unwrap();
    // "Copied" goes after a moment.
    vcx.executor()
        .advance_clock(super::super::edit::COPIED_FOR * 2);
    vcx.run_until_parked();
    w.update(&mut vcx, |e, _, _| assert!(e.code_copied.is_none()))
        .unwrap();
}

#[gpui_kit::test]
fn code_hover_and_copied_go_on_edit_and_scroll(cx: &mut TestAppContext) {
    // Neon: they name offsets and painted positions, which an edit or
    // a scroll the mouse did not make leaves stale.
    let doc = format!("{CODE}{}", "line\n".repeat(200));
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, _| e.move_to(0, false, false))
        .unwrap();
    copy_button(w, &mut vcx);
    // Scrolled as the keyboard or scrollbar scrolls: no hover.
    w.update(&mut vcx, |e, _, _| e.view.scroll_y = px(30.))
        .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| assert_eq!(e.view.code_hover, None))
        .unwrap();
    w.update(&mut vcx, |e, _, _| e.view.scroll_y = px(0.))
        .unwrap();
    let button = copy_button(w, &mut vcx);
    vcx.simulate_click(button, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        assert!(e.view.code_hover.is_some() && e.code_copied.is_some());
        e.insert("x", true);
        assert!(e.view.code_hover.is_none(), "an edit drops the hover");
        assert!(e.code_copied.is_none(), "and the Copied label");
    })
    .unwrap();
}

#[gpui_kit::test]
fn an_earlier_copy_s_timer_leaves_a_later_label(cx: &mut TestAppContext) {
    // Neon: a copy whose label an edit dropped must not clear the
    // label of the next copy when its own time is up.
    let (w, mut vcx) = painted(cx, CODE);
    let code = CODE.find("fn a").unwrap();
    let half = super::super::edit::COPIED_FOR * 2 / 3;
    w.update(&mut vcx, |e, _, cx| {
        assert!(e.copy_code_block(code, cx));
        e.insert("x", true);
    })
    .unwrap();
    vcx.executor().advance_clock(half);
    w.update(&mut vcx, |e, _, cx| assert!(e.copy_code_block(code, cx)))
        .unwrap();
    // The first copy's time is up; the second's is not.
    vcx.executor().advance_clock(half);
    vcx.run_until_parked();
    w.update(&mut vcx, |e, _, _| assert!(e.code_copied.is_some()))
        .unwrap();
    vcx.executor().advance_clock(half);
    vcx.run_until_parked();
    w.update(&mut vcx, |e, _, _| assert!(e.code_copied.is_none()))
        .unwrap();
}

#[gpui_kit::test]
fn front_matter_draws_as_code_with_a_badge(cx: &mut TestAppContext) {
    // As SKILL.md files start: once a rule and a setext heading.
    let doc = "\u{FEFF}---\r\nname: x\r\n---\r\n\r\nbody\r\n";
    let (w, mut vcx) = painted(cx, doc);
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        assert!(matches!(
            e.live.blocks().blocks()[0].kind,
            markaround_syntax::BlockKind::FrontMatter(markaround_syntax::FrontMatterKind::Yaml)
        ));
        for caret in [e.buffer.len_bytes(), 0, 6] {
            e.move_to(caret, false, false);
            let head = e.line_view(0);
            assert_eq!(head.display, "---", "{caret}");
            assert_eq!(head.fence.unwrap().badge.as_deref(), Some("YAML"));
            let inside = e.line_view(1);
            assert_eq!(inside.display, "name: x");
            assert!(inside.code_block && inside.heading.is_none());
            assert_eq!(e.line_view(2).display, "---");
            assert!(!e.line_view(2).rule);
        }
        // Line heights never change: no line is a heading.
        let g = &e.view.layout.as_ref().unwrap().geometry;
        assert!((0..3).all(|l| g.height(l) == g.height(4)));
        // Formatting treats it as code, and nothing changed a byte.
        assert_eq!(
            e.format_flags_at(6..6),
            markaround_syntax::format::ActiveFormatFlags::CODE_BLOCK
        );
        assert_eq!(e.buffer.save_bytes(), doc.as_bytes());
    })
    .unwrap();
    // In Reading Mode too.
    w.update(&mut vcx, |e, _, _| {
        e.view.mode = crate::live::ViewMode::Reading;
        assert_eq!(e.line_view(0).fence.unwrap().badge.as_deref(), Some("YAML"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_tab_indented_list_item_block_copies_from_its_first_column(cx: &mut TestAppContext) {
    // Neon: the caret before the backticks is in the block, and the
    // code keeps the columns of a tab past the item's indent.
    let doc = "- ```c\n\tx;\n  ```\n\nend\n";
    let (w, mut vcx) = painted(cx, doc);
    let copied = |w: WindowHandle<Editor>, vcx: &mut VisualTestContext| {
        w.update(vcx, |e, _, cx| assert!(e.copy_code_block(e.view.caret, cx)))
            .unwrap();
        vcx.read_from_clipboard().and_then(|c| c.text())
    };
    w.update(&mut vcx, |e, _, _| {
        assert!(!e.line_view(0).display.contains("```"), "hidden away");
        e.move_to(0, false, false);
        assert!(e.caret_in_fenced_code());
        let head = e.line_view(0);
        assert!(head.display.ends_with("```c"), "{:?}", head.display);
        assert!(head.fence.unwrap().badge.is_none());
    })
    .unwrap();
    assert_eq!(copied(w, &mut vcx).as_deref(), Some("  x;\n"));
    // In Source Mode, without assistive technology, then with it.
    w.update(&mut vcx, |e, _, _| {
        e.toggle_view_mode();
        assert!(e.caret_in_fenced_code());
    })
    .unwrap();
    assert_eq!(copied(w, &mut vcx).as_deref(), Some("  x;\n"));
    w.update(&mut vcx, |e, _, _| {
        e.a11y_tree();
        e.insert("", true);
        assert!(e.caret_in_fenced_code());
        assert!(!e.live.blocks().blocks().is_empty());
    })
    .unwrap();
    assert_eq!(copied(w, &mut vcx).as_deref(), Some("  x;\n"));
}

#[gpui_kit::test]
fn a_pane_too_narrow_for_the_copy_button_has_none(cx: &mut TestAppContext) {
    // Neon: a button sticking out left of the block was cut off.
    let (w, mut vcx) = painted(cx, CODE);
    for (width, fits) in [(800., true), (70., false)] {
        vcx.simulate_resize(gpui_kit::size(px(width), px(600.)));
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| {
            let l = e.view.layout.as_ref().unwrap();
            let b = &l.code_boxes[0];
            assert_eq!(b.button.is_some(), fits, "at {width}");
            assert!(b.button.is_none_or(|r| r.left() >= b.left));
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn reading_mode_draws_the_header_and_copies_too(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, CODE);
    w.update(&mut vcx, |e, _, _| {
        e.toggle_reading_mode();
        // Even with the caret in the block, nothing is revealed.
        e.move_to(CODE.find("fn a").unwrap(), false, false);
        assert_eq!(e.line_view(2).display, "");
    })
    .unwrap();
    let button = copy_button(w, &mut vcx);
    vcx.simulate_click(button, Modifiers::none());
    assert_eq!(
        vcx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("fn a() {}\r\n")
    );
}

/// A fenced block in a known language is painted in its syntax
/// colours, in every View Mode, inside a quote too;
/// the colours are the drawn Appearance's.
#[gpui_kit::test]
fn fenced_code_is_painted_in_syntax_colours(cx: &mut TestAppContext) {
    use super::{run_color, RunStyle};
    use crate::appearance::{Appearance, DARK, LIGHT};
    use crate::live::ViewMode;
    use markaround_highlight::Role;
    let doc = "# T\n\n> ```python\n> def f():\n>     return 'a'\n> ```\n\nend\n";
    let (w, mut vcx) = painted(cx, doc);
    for mode in [ViewMode::Live, ViewMode::Source, ViewMode::Reading] {
        w.update(&mut vcx, |e, _, cx| {
            e.set_view_mode(mode);
            cx.notify();
        })
        .unwrap();
        // The grammar may load in the background first.
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| {
            let l = e.view.layout.as_ref().expect("painted");
            let roles = |line: usize| -> Vec<(String, Role)> {
                let pl = l.lines.iter().find(|pl| pl.line == line).expect("line");
                let mut at = 0;
                let mut out = vec![];
                for (len, st) in &pl.view.runs {
                    if let Some(r) = st.syntax {
                        out.push((
                            pl.view.display.get(at..at + len).unwrap_or("").to_string(),
                            r,
                        ));
                    }
                    at += len;
                }
                out
            };
            let def = roles(3);
            assert!(
                def.contains(&("def".into(), Role::Keyword)),
                "{mode:?}: {def:?}"
            );
            assert!(
                def.contains(&("f".into(), Role::Function)),
                "{mode:?}: {def:?}"
            );
            let ret = roles(4);
            assert!(
                ret.contains(&("'a'".into(), Role::String)),
                "{mode:?}: {ret:?}"
            );
            // No colour on the quote markers or the fences.
            assert!(
                def.iter().all(|(t, _)| !t.contains('>')),
                "{mode:?}: {def:?}"
            );
            assert!(roles(2).is_empty() && roles(5).is_empty(), "{mode:?}");
        })
        .unwrap();
    }
    let st = RunStyle {
        syntax: Some(Role::Keyword),
        ..RunStyle::default()
    };
    crate::appearance::set_for_tests(Appearance::Dark);
    assert_eq!(run_color(st), DARK.syntax.keyword);
    crate::appearance::set_for_tests(Appearance::Light);
    assert_eq!(run_color(st), LIGHT.syntax.keyword);
    // Dimmed syntax stays dim.
    assert_eq!(run_color(RunStyle { dim: true, ..st }), LIGHT.faint);
}

#[gpui_kit::test]
fn copy_code_block_copies_the_block_at_the_caret(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, CODE);
    w.update(&mut vcx, |e, _, cx| {
        // At the end, outside the block: nothing to copy.
        assert!(!e.caret_in_fenced_code());
        assert!(!e.copy_code_block(e.view.caret, cx));
        // On the closing fence, in Live Preview: both fences show.
        e.move_to(CODE.find("```\r\n\n").unwrap() + 3, false, false);
        assert_eq!(e.line_view(2).display, "```rust");
        assert_eq!(e.line_view(4).display, "```");
        assert!(e.caret_in_fenced_code());
        // In Source Mode too.
        e.toggle_view_mode();
        assert!(e.caret_in_fenced_code());
    })
    .unwrap();
    w.update(&mut vcx, |e, _, cx| {
        assert!(e.copy_code_block(e.view.caret, cx))
    })
    .unwrap();
    assert_eq!(
        vcx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("fn a() {}\r\n")
    );
    w.update(&mut vcx, |e, _, _| assert_eq!(e.buffer.text(), CODE))
        .unwrap();
}

#[gpui_kit::test]
fn reading_mode_follows_links_and_locks_checkboxes(cx: &mut TestAppContext) {
    let doc = "[site](https://e.com) text\n\n- [ ] task\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    let (w, mut vcx) = painted(cx, doc);
    w.update(&mut vcx, |e, _, _| e.toggle_reading_mode())
        .unwrap();
    redraw(w, &mut vcx);
    let (link, check) = w
        .update(&mut vcx, |e, _, _| {
            assert!(e.view.layout.as_ref().unwrap().tables[0].chrome.is_empty());
            let link = at(e, 0, None, 8.0);
            let o = e.char_at_point(link).expect("the link's text");
            assert_eq!(e.link_at(o).as_deref(), Some("https://e.com"));
            // The caret is on the task's line; nothing is revealed, so
            // its checkbox is drawn.
            e.move_to(doc.find("task").unwrap(), false, false);
            let (x0, y) = (at(e, 2, None, -PAD).x, at(e, 2, None, 0.).y);
            let check = (0..200)
                .map(|x| point(x0 + px(x as f32), y))
                .find(|&p| e.task_at_point(p).is_some())
                .expect("the checkbox");
            (link, check)
        })
        .unwrap();
    vcx.simulate_click(check, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(e.buffer.text(), doc, "the checkbox is locked");
        assert!(!e.buffer.is_dirty());
    })
    .unwrap();
    assert_eq!(vcx.opened_url(), None);
    vcx.simulate_click(link, Modifiers::none());
    assert_eq!(vcx.opened_url().as_deref(), Some("https://e.com"));
    // Back in Live Preview, a plain click only places the caret.
    w.update(&mut vcx, |e, _, _| e.toggle_reading_mode())
        .unwrap();
    redraw(w, &mut vcx);
    let link = w.update(&mut vcx, |e, _, _| at(e, 0, None, 8.0)).unwrap();
    vcx.simulate_click(link, Modifiers::none());
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(e.buffer.line_of(e.view.caret), 0)
    })
    .unwrap();
}

/// A paragraph of one long line, and what follows it.
fn long_doc() -> String {
    format!(
        "{}end\n\n```\n{}\n```\n",
        "word ".repeat(80),
        "code ".repeat(80)
    )
}

/// The painted rows of `line`: (display range, x of the row's start).
fn rows_of(e: &Editor, line: usize) -> Vec<std::ops::Range<usize>> {
    let l = e.view.layout.as_ref().expect("painted");
    let pl = l.lines.iter().find(|pl| pl.line == line).expect("line");
    (0..pl.rows.count()).map(|r| pl.rows.range(r)).collect()
}

/// The window point `dx` into row `row` of `line`, mid-row.
fn at_row(e: &Editor, line: usize, row: usize, dx: f32) -> Point<Pixels> {
    let l = e.view.layout.as_ref().expect("painted");
    let g = &l.geometry;
    point(
        l.text_left + px(dx),
        l.bounds.top() + px(PAD + g.y_of(line) + g.row_h(line) * (row as f32 + 0.5)) - l.scroll_y,
    )
}

#[gpui_kit::test]
fn long_lines_wrap_to_the_column_in_every_view_mode(cx: &mut TestAppContext) {
    use crate::live::ViewMode;
    use crate::LINE_H;
    let doc = long_doc();
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, _| e.move_to(0, false, false))
        .unwrap();
    for mode in [ViewMode::Live, ViewMode::Reading, ViewMode::Source] {
        if w.update(&mut vcx, |e, _, _| e.view.mode).unwrap() != mode {
            // Not the resize: switching modes, drawn before timing.
            w.update(&mut vcx, |e, _, _| e.set_view_mode(mode)).unwrap();
            redraw(w, &mut vcx);
        }
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, _| {
            let col = px(e.view.column.width);
            let rows = rows_of(e, 0);
            assert!(rows.len() >= 2, "{mode:?}: {rows:?}");
            // Rows cover the line, in order, each breaking after a space.
            assert_eq!(rows[0].start, 0);
            assert_eq!(rows.last().unwrap().end, "word ".repeat(80).len() + 3);
            for r in rows.windows(2) {
                assert_eq!(r[0].end, r[1].start);
                assert_eq!(doc.get(r[0].end - 1..r[0].end), Some(" "), "{mode:?}");
            }
            let l = e.view.layout.as_ref().unwrap();
            let pl = l.lines.iter().find(|pl| pl.line == 0).unwrap();
            for (_, x, row) in pl.rows.iter() {
                // Only its trailing space may pass the column's edge.
                let text = row.text.trim_end();
                assert!(x + row.x_for_index(text.len()) <= col, "{mode:?}");
            }
            // The geometry has the line's rows.
            let g = l.geometry.clone();
            assert_eq!(g.height(0), LINE_H * rows.len() as f32, "{mode:?}");
            // Code keeps its lines whole when rendered; Source Mode
            // wraps everything.
            let code = rows_of(e, 3);
            if mode == ViewMode::Source {
                assert!(code.len() >= 2);
            } else {
                assert_eq!(code.len(), 1, "{mode:?}");
                assert_eq!(g.height(3), LINE_H);
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn rendered_prose_keeps_to_a_readable_measure(cx: &mut TestAppContext) {
    use crate::live::ViewMode;
    let (w, mut vcx) = painted(cx, &long_doc());
    w.update(&mut vcx, |e, _, _| {
        let l = e.view.layout.as_ref().unwrap();
        // A wide window: the measure, centred.
        assert_eq!(e.view.column.width, crate::wrap::MEASURE);
        let left = l.text_left - l.bounds.left();
        let right = l.bounds.right() - (l.text_left + px(e.view.column.width));
        assert!((left - right).abs() < px(1.), "{left:?} {right:?}");
        e.set_view_mode(ViewMode::Source);
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        let l = e.view.layout.as_ref().unwrap();
        assert_eq!(l.text_left - l.bounds.left(), px(PAD));
        assert!(e.view.column.width > crate::wrap::MEASURE);
    })
    .unwrap();
}

#[gpui_kit::test]
fn clicks_and_arrows_move_by_rows(cx: &mut TestAppContext) {
    let doc = long_doc();
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, _| e.move_to(0, false, false))
        .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, window, _| {
        let rows = rows_of(e, 0);
        // A click on the second row lands in it.
        let o = e.offset_at_point(at_row(e, 0, 1, 30.0)).unwrap();
        assert!(rows[1].contains(&o), "{o} in {rows:?}");
        // Past a row's end: before the space it broke at, on that row.
        let o = e.offset_at_point(at_row(e, 0, 0, 2000.0)).unwrap();
        assert_eq!(o, rows[0].end - 1);
        // Down and Up keep to the column, by rows.
        e.move_to(2, false, false);
        e.vertical(1, false, window);
        assert_eq!(e.view.caret, rows[1].start + 2);
        e.vertical(1, false, window);
        assert_eq!(e.view.caret, rows[2].start + 2);
        e.vertical(-2, false, window);
        assert_eq!(e.view.caret, 2);
        // Home and End: the row's start and end.
        e.move_to(rows[1].start + 3, false, false);
        let end = e.row_edge(true, window);
        assert_eq!(end, rows[1].end - 1);
        assert_eq!(e.row_edge(false, window), rows[1].start);
        // The last row's end is the line's.
        e.move_to(rows.last().unwrap().start + 1, false, false);
        assert_eq!(e.row_edge(true, window), e.buffer.line_end(0));
        // Down from the last row goes to the next line.
        e.vertical(1, false, window);
        assert_eq!(e.buffer.line_of(e.view.caret), 1);
    })
    .unwrap();
}

#[gpui_kit::test]
fn ime_bounds_follow_the_caret_row(cx: &mut TestAppContext) {
    use gpui_kit::EntityInputHandler as _;
    let doc = long_doc();
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, _| e.move_to(0, false, false))
        .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, window, cx| {
        let rows = rows_of(e, 0);
        let bounds = e.view.layout.as_ref().unwrap().bounds;
        let o = rows[1].start + 1;
        let r = e.bounds_for_range(o..o + 1, bounds, window, cx).unwrap();
        let want = at_row(e, 0, 1, 0.);
        assert!(r.top() < want.y && want.y < r.bottom(), "{r:?} {want:?}");
        assert!(r.left() < want.x + px(20.));
        // The point maps back to the offset.
        let back = e
            .character_index_for_point(point(r.left() + px(1.), r.center().y), window, cx)
            .unwrap();
        assert_eq!(back, o);
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_resize_rewraps_and_keeps_the_top_line_in_place(cx: &mut TestAppContext) {
    let mut doc = String::new();
    for i in 0..400 {
        doc.push_str(&format!("{i} {}\n\n", "word ".repeat(40)));
    }
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, cx| {
        e.set_view_mode(crate::live::ViewMode::Source);
        e.move_to(0, false, false);
        e.view.scroll_y = px(5000.);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    let top_line = |e: &Editor| {
        let l = e.view.layout.as_ref().unwrap();
        l.geometry
            .line_at(f32::from(l.scroll_y - px(PAD)), e.buffer.len_lines())
    };
    let (line, rows) = w
        .update(&mut vcx, |e, _, _| {
            (top_line(e), rows_of(e, top_line(e)).len())
        })
        .unwrap();
    for width in [700., 400., 1200.] {
        vcx.simulate_resize(gpui_kit::size(px(width), px(800.)));
        vcx.run_until_parked();
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(top_line(e), line, "at {width}");
            let n = rows_of(e, line).len();
            if width < 1000. {
                assert!(n > rows, "narrower: more rows ({n} vs {rows})");
            }
            // Painted lines are measured; the rest are estimates.
            let l = e.view.layout.as_ref().unwrap();
            for pl in &l.lines {
                assert_eq!(l.geometry.rows(pl.line), pl.rows.count().max(1));
            }
        })
        .unwrap();
    }
}

/// A banner that makes the view shorter does not cover the caret's line; a
/// caret scrolled out of view is not scrolled back to.
#[gpui_kit::test]
fn a_view_made_shorter_keeps_the_carets_line_in_view(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, &"line\n".repeat(200));
    let caret_y = |e: &Editor| {
        let l = e.view.layout.as_ref().unwrap();
        let line = e.buffer.line_of(e.view.caret);
        let top = px(l.geometry.y_of(line) + PAD) - l.scroll_y;
        (top, top + px(crate::LINE_H), l.bounds.size.height)
    };
    let mut shorter = |w: WindowHandle<Editor>, h: f32| {
        vcx.simulate_resize(gpui_kit::size(px(800.), px(h)));
        vcx.run_until_parked();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, _| (caret_y(e), e.view.scroll_y))
            .unwrap()
    };
    shorter(w, 600.);
    for h in [570., 400., 200.] {
        let ((top, bottom, view_h), _) = shorter(w, h);
        assert!(
            top >= px(0.) && bottom <= view_h,
            "{h}: {top:?} {bottom:?} {view_h:?}"
        );
    }
    shorter(w, 600.);
    w.update(cx, |e, _, cx| {
        e.view.scroll_y = px(0.);
        cx.notify();
    })
    .unwrap();
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    redraw(w, &mut vcx);
    vcx.simulate_resize(gpui_kit::size(px(800.), px(400.)));
    vcx.run_until_parked();
    let y = w.update(&mut vcx, |e, _, _| e.view.scroll_y).unwrap();
    assert_eq!(y, px(0.), "the user scrolled away");
}

#[gpui_kit::test]
fn the_scrollbar_drags_and_pages(cx: &mut TestAppContext) {
    let doc = "line\n".repeat(500);
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, cx| {
        e.move_to(0, false, false);
        e.view.scroll_y = px(0.);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    let (thumb, track, view_h) = w
        .update(&mut vcx, |e, _, _| {
            let l = e.view.layout.as_ref().unwrap();
            let sb = l.scrollbar.expect("a long Document has a scrollbar");
            (sb.thumb, sb.track, l.bounds.size.height)
        })
        .unwrap();
    // A click in the track below the thumb: a page down.
    let below = point(thumb.center().x, track.bottom() - px(5.));
    vcx.simulate_click(below, Modifiers::none());
    let scrolled = w.update(&mut vcx, |e, _, _| e.view.scroll_y).unwrap();
    assert_eq!(scrolled, view_h - px(crate::LINE_H));
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(e.view.caret, 0, "the caret stays")
    })
    .unwrap();
    // Dragging the thumb to the bottom scrolls to the end.
    let thumb = w
        .update(&mut vcx, |e, _, _| {
            e.view.layout.as_ref().unwrap().scrollbar.unwrap().thumb
        })
        .unwrap();
    vcx.simulate_mouse_down(thumb.center(), MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        point(thumb.center().x, track.bottom() + px(50.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        point(thumb.center().x, track.bottom() + px(50.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    vcx.run_until_parked();
    w.update(&mut vcx, |e, _, _| {
        let l = e.view.layout.as_ref().unwrap();
        assert_eq!(l.scroll_y, l.max_scroll);
        assert!(e.scrollbar_drag.is_none());
        assert_eq!(e.view.caret, 0);
    })
    .unwrap();
    // A short Document has none.
    let (w, _vcx) = painted(cx, "short\n");
    w.update(cx, |e, _, _| {
        assert!(e.view.layout.as_ref().unwrap().scrollbar.is_none())
    })
    .unwrap();
}

/// Glyphs after a tab move to the next tab stop; the tab's own glyph
/// stays where it starts, and every glyph keeps its byte index.
#[test]
fn tab_stops_move_the_glyphs_after_each_tab() {
    use gpui_kit::{FontId, GlyphId, LineLayout, ShapedGlyph, ShapedGlyphs, ShapedRun};
    // "ab\tc\td", each glyph 10 wide, the tabs shaped as spaces.
    let glyphs = (0..6)
        .map(|i| ShapedGlyph {
            id: GlyphId(0),
            position: point(px(10. * i as f32), px(0.)),
            index: i,
            is_emoji: false,
        })
        .collect();
    let layout = LineLayout {
        font_size: px(14.),
        width: px(60.),
        ascent: px(10.),
        descent: px(4.),
        runs: vec![ShapedRun {
            font_id: FontId(0),
            glyphs: ShapedGlyphs::from_vec(glyphs),
        }],
        len: 6,
    };
    let out = super::with_tab_stops(&layout, &[2, 4], px(32.));
    let xs: Vec<(usize, f32)> = out.runs[0]
        .glyphs
        .iter()
        .map(|g| (g.index, f32::from(g.position.x)))
        .collect();
    // a, b, the tab at 20; c at the stop 32; the tab at 42; d at 64.
    assert_eq!(
        xs,
        [(0, 0.), (1, 10.), (2, 20.), (3, 32.), (4, 42.), (5, 64.)]
    );
    assert_eq!(out.width, px(74.));
    assert_eq!(out.x_for_index(3), px(32.));
    assert_eq!(out.closest_index_for_x(px(30.)), 3);
    // A tab starting just short of a stop goes on to the next one.
    let near = super::with_tab_stops(&layout, &[2], px(22.));
    assert_eq!(near.x_for_index(3), px(44.));
    // No tabs: unchanged.
    let same = super::with_tab_stops(&layout, &[], px(32.));
    assert_eq!(same.width, layout.width);
}

/// A layout of glyphs at (byte index, x), split into runs of `per_run`
/// glyphs, `width` wide.
fn glyph_layout(glyphs: &[(usize, f32)], per_run: usize, width: f32) -> gpui_kit::LineLayout {
    use gpui_kit::{FontId, GlyphId, LineLayout, ShapedGlyph, ShapedGlyphs, ShapedRun};
    LineLayout {
        font_size: px(14.),
        width: px(width),
        ascent: px(10.),
        descent: px(4.),
        runs: glyphs
            .chunks(per_run.max(1))
            .map(|c| ShapedRun {
                font_id: FontId(0),
                glyphs: ShapedGlyphs::from_vec(
                    c.iter()
                        .map(|&(index, x)| ShapedGlyph {
                            id: GlyphId(0),
                            position: point(px(x), px(0.)),
                            index,
                            is_emoji: false,
                        })
                        .collect(),
                ),
            })
            .collect(),
        len: glyphs.last().map_or(0, |g| g.0 + 1),
    }
}

/// The glyphs' (index, x), run after run.
fn glyph_xs(l: &gpui_kit::LineLayout) -> Vec<(usize, f32)> {
    l.runs
        .iter()
        .flat_map(|r| r.glyphs.iter())
        .map(|g| (g.index, f32::from(g.position.x)))
        .collect()
}

/// `with_tab_stops` by its definition: each tab from `x_for_index`,
/// rescanned per tab.
fn tab_stops_by_definition(
    layout: &gpui_kit::LineLayout,
    tabs: &[usize],
    stop: f32,
) -> Vec<(usize, f32)> {
    let min = stop / super::TAB_COLUMNS * 0.95;
    let mut shifts = vec![];
    let mut shift = 0f32;
    for &t in tabs {
        let start = f32::from(layout.x_for_index(t)) + shift;
        let end = f32::from(layout.x_for_index(t + 1)) + shift;
        let stops = ((start + min) / stop).floor() + 1.0;
        shift += stop * stops - end;
        shifts.push((t, shift));
    }
    glyph_xs(layout)
        .into_iter()
        .map(|(i, x)| {
            let s = shifts
                .iter()
                .rev()
                .find(|&&(t, _)| t < i)
                .map_or(0., |s| s.1);
            (i, x + s)
        })
        .collect()
}

/// Tab stops are found in one pass over the glyphs, however many tabs
/// a line holds, and agree with their definition: consecutive tabs, a
/// tab at the end, runs split anywhere (bug: each tab rescanned the
/// line, so a line of thousands of tabs took seconds to shape).
#[test]
fn tab_stops_take_one_pass_over_a_line_of_many_tabs() {
    // "a\t\tbc\td\t": a 10 wide, the rest 7.
    let glyphs = [
        (0, 0.),
        (1, 10.),
        (2, 17.),
        (3, 24.),
        (4, 31.),
        (5, 38.),
        (6, 45.),
        (7, 52.),
    ];
    for per_run in 1..=8 {
        let l = glyph_layout(&glyphs, per_run, 59.);
        for tabs in [&[1usize, 2, 5, 7][..], &[7], &[1], &[]] {
            let out = super::with_tab_stops(&l, tabs, px(28.));
            assert_eq!(
                glyph_xs(&out),
                tab_stops_by_definition(&l, tabs, 28.),
                "{per_run} {tabs:?}"
            );
        }
    }
    // 40,000 tabs between letters: linear, not quadratic.
    let n = 80_000;
    let glyphs: Vec<(usize, f32)> = (0..n).map(|i| (i, 7. * i as f32)).collect();
    let tabs: Vec<usize> = (1..n).step_by(2).collect();
    let l = glyph_layout(&glyphs, 1000, 7. * n as f32);
    let t = std::time::Instant::now();
    let out = super::with_tab_stops(&l, &tabs, px(28.));
    assert!(
        t.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        t.elapsed()
    );
    // Each letter after a tab starts on a stop.
    let xs = glyph_xs(&out);
    for &(i, x) in xs.iter().skip(2).step_by(2).take(50) {
        assert_eq!(x % 28., 0., "glyph {i} at {x}");
    }
}

/// A right-to-left line keeps its tabs as shaped (a space): its glyphs
/// are not in byte order, so a tab's end can come before its start
/// (bug: `שלום\tעולם` moved the wrong glyphs over the text before).
#[test]
fn a_right_to_left_line_keeps_its_tabs_as_shaped() {
    // "אב\tגד" drawn right to left: 2-byte letters, the tab at 4.
    let glyphs = [(7, 0.), (5, 9.), (4, 18.), (2, 23.), (0, 32.)];
    let l = glyph_layout(&glyphs, 2, 41.);
    let out = super::with_tab_stops(&l, &[4], px(28.));
    assert_eq!(glyph_xs(&out), glyph_xs(&l));
    assert_eq!(out.width, l.width);
    // In byte order, the same tab is widened.
    let ltr = glyph_layout(&[(0, 0.), (2, 9.), (4, 18.), (5, 23.), (7, 32.)], 2, 41.);
    assert_eq!(
        super::with_tab_stops(&ltr, &[4], px(28.)).x_for_index(5),
        px(28.)
    );
}

/// A tab in Live Preview prose is drawn as a gap to a tab stop (a
/// proportional font draws a raw tab with no width), and offsets and
/// x still map both ways across it (bug: `Col1\tCol2` drew
/// `Col1Col2`).
#[gpui_kit::test]
fn a_tab_in_prose_reaches_a_tab_stop(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, "x\n");
    w.update(&mut vcx, |_, window, _| {
        let text = "Col1\tCol2\tCol3";
        for prose in [true, false] {
            let mut view = crate::preview::LineView::source(text);
            view.prose = prose;
            let shaped = super::shape(&view, window);
            assert_eq!(shaped.text.as_ref(), text, "the text as it is");
            let c = shaped.x_for_index(1) - shaped.x_for_index(0);
            let (tab, col2) = (shaped.x_for_index(4), shaped.x_for_index(5));
            assert!(col2 - tab >= c * 0.9, "prose {prose}: {tab:?} {col2:?}");
            let (tab2, col3) = (shaped.x_for_index(9), shaped.x_for_index(10));
            assert!(col3 > tab2);
            // Col2 and Col3 start on tab stops: a leading tab reaches
            // the first.
            let mut lead = crate::preview::LineView::source("\tx");
            lead.prose = prose;
            let stop = super::shape(&lead, window).x_for_index(1);
            assert!(stop > c, "prose {prose}: {stop:?}");
            for x in [col2, col3] {
                let n = f32::from(x) / f32::from(stop);
                assert!(
                    (n - n.round()).abs() < 0.01,
                    "prose {prose}: {x:?} {stop:?}"
                );
            }
            for d in 0..=text.len() {
                let x = shaped.x_for_index(d);
                assert_eq!(shaped.closest_index_for_x(x), d, "prose {prose}: {d}");
            }
        }
    })
    .unwrap();
}

/// An image chip is no wider than the column, and a text too long for
/// it is cut off at its inner edge (bug: a long decode error ran past
/// the chip's border and off the window).
#[test]
fn a_long_chip_text_is_cut_off_inside_the_chip() {
    let at = point(px(100.), px(50.));
    let (b, cut) = super::chip_bounds(at, px(900.), px(400.));
    assert_eq!(b.size.width, px(400.));
    assert_eq!(cut, Some(px(490.)));
    let (b, cut) = super::chip_bounds(at, px(100.), px(400.));
    assert_eq!(b.size.width, px(120.));
    assert_eq!(cut, None, "a text that fits is drawn whole");
}

/// In a column narrower than the padding and the fade, a chip's cut
/// and its fade stay inside its left border (bug: the 28px fade was
/// drawn left of the chip in a narrow pane).
#[test]
fn a_narrow_chip_keeps_its_fade_inside_it() {
    let at = point(px(100.), px(50.));
    for col in [39., 30., 12., 1.] {
        let (b, cut) = super::chip_bounds(at, px(900.), px(col));
        let cut = cut.unwrap();
        assert!(cut > b.left() && cut <= b.right(), "{col}: {cut:?}");
        if let Some(q) = super::chip_fade(b, cut, super::pal().error_chip_bg) {
            assert!(
                q.bounds.left() >= b.left() + px(1.),
                "{col}: {:?}",
                q.bounds
            );
            assert!(q.bounds.right() <= b.right(), "{col}: {:?}", q.bounds);
            assert!(q.bounds.size.width > px(0.), "{col}");
        }
    }
    let (b, cut) = super::chip_bounds(at, px(900.), px(400.));
    let q = super::chip_fade(b, cut.unwrap(), super::pal().error_chip_bg).unwrap();
    assert_eq!(q.bounds.size.width, px(28.), "a wide chip's fade is whole");
}

#[gpui_kit::test]
fn wrapped_rows_map_offsets_and_x_both_ways(cx: &mut TestAppContext) {
    let (w, mut vcx) = painted(cx, "x\n");
    w.update(&mut vcx, |_, window, _| {
        let text = "- alpha beta gamma delta epsilon zeta";
        let view = crate::preview::LineView::source(text);
        let shaped = super::shape(&view, window);
        let cw = shaped.x_for_index(1);
        let rows = crate::wrap::Rows::wrap(shaped, cw * 14., crate::wrap::hang_at(text));
        assert!(rows.count() >= 3);
        // Rows after the first hang under the item's text.
        assert_eq!(rows.row_x(1), cw * 2.);
        for d in 0..=text.len() {
            let (r, x) = rows.position(d);
            assert!(rows.range(r).contains(&d) || d == text.len());
            // Back from x: the same offset, except a row's end, which
            // is drawn as the next row's start.
            let back = rows.closest_index(r, x);
            assert_eq!(back, d, "offset {d}");
        }
        // A selection across rows covers each to its end.
        let spans = rows.spans(3, rows.range(2).start + 2);
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].0, 0);
        assert!(spans[1].1 == rows.row_x(1));
    })
    .unwrap();
}

/// PRD 3: a 5 MB, 50,000-line Document re-wraps on a window resize
/// within a frame. Only the lines in view are shaped; the rest of the
/// geometry is estimated from line lengths, in one pass.
#[gpui_kit::test]
fn resizing_a_large_document_stays_within_budget(cx: &mut TestAppContext) {
    let mut doc = String::new();
    for i in 0..5_000 {
        doc.push_str(&format!("## Section *{i}*\n\n"));
        for _ in 0..4 {
            doc.push_str(&"word ".repeat(50));
            doc.push_str("\n\n");
        }
    }
    assert!(doc.len() > 5_000_000 && doc.lines().count() >= 50_000);
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, cx| {
        e.move_to(doc.len() / 2, false, false);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    let budget = std::time::Duration::from_millis(if cfg!(debug_assertions) { 50 } else { 8 });
    let mut times = vec![];
    // Source Mode's column is the window's width: every resize re-wraps.
    let modes = [crate::live::ViewMode::Live, crate::live::ViewMode::Source];
    let widths = [900., 700., 1300., 500., 1100., 800.];
    for (i, (mode, width)) in modes
        .into_iter()
        .flat_map(|m| widths.into_iter().map(move |w| (m, w)))
        .enumerate()
    {
        if w.update(&mut vcx, |e, _, _| e.view.mode).unwrap() != mode {
            // Not the resize: switching modes, drawn before timing.
            w.update(&mut vcx, |e, _, _| e.set_view_mode(mode)).unwrap();
            redraw(w, &mut vcx);
        }
        let t = std::time::Instant::now();
        vcx.simulate_resize(gpui_kit::size(px(width), px(900. - 10. * i as f32)));
        vcx.run_until_parked();
        times.push(t.elapsed());
        w.update(&mut vcx, |e, _, _| {
            let l = e.view.layout.as_ref().unwrap();
            // Only what is in view was shaped.
            assert!(l.lines.len() < 100, "{}", l.lines.len());
            assert!(l.scrollbar.is_some());
        })
        .unwrap();
    }
    times.sort();
    let median = times[times.len() / 2];
    eprintln!("resize frames: {times:?}");
    assert!(median < budget, "{median:?} (budget {budget:?})");
}

/// Neon: after the caret moves onto a line whose syntax it reveals,
/// keys and IME queries before the next paint use the revealed view,
/// not the painted one.
#[gpui_kit::test]
fn rows_asked_before_the_next_paint_follow_the_revealed_view(cx: &mut TestAppContext) {
    let doc = format!("{}\n\nend\n", "**bold** ".repeat(70));
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, window, _| {
        let painted = e.view.layout.as_ref().unwrap().lines[0].view.clone();
        e.move_to(0, false, false);
        e.move_to(e.buffer.line_end(0), true, false);
        let now = e.line_view(0);
        assert_ne!(painted, now, "the selection reveals syntax");
        let (view, rows) = e.visual_line(0, window);
        assert_eq!(view, now);
        let fresh = e.rows_for(0, &now, window);
        let ranges = |r: &crate::wrap::Rows| (0..r.count()).map(|i| r.range(i)).collect::<Vec<_>>();
        assert_eq!(ranges(&rows), ranges(&fresh));
        assert_eq!(e.row_count(0, px(0.), window), fresh.count());
    })
    .unwrap();
}

/// Neon: scrolled to the bottom of lines estimated far taller than
/// they are drawn (long link targets, hidden), every painted line is
/// measured and the lines fill the view.
#[gpui_kit::test]
fn every_painted_line_is_measured_after_a_jump_to_the_end(cx: &mut TestAppContext) {
    let line = format!("[a](https://e.com/{})", "x".repeat(900));
    let doc = format!("{}end", format!("{line}\n").repeat(300));
    // First painted at the top: nothing near the end is measured.
    let w = cx.add_window(move |_, cx| {
        let mut e = Editor::open(None, cx.focus_handle());
        e.buffer = Buffer::open(doc.as_bytes()).unwrap();
        e.live.reset();
        e.view.follow_caret = false;
        e
    });
    let mut vcx = VisualTestContext::from_window(w.into(), cx);
    vcx.run_until_parked();
    w.update(&mut vcx, |e, _, cx| {
        assert_eq!(e.view.layout.as_ref().unwrap().lines[0].line, 0);
        e.view.follow_caret = false;
        e.view.scroll_y = px(1e9);
        cx.notify();
    })
    .unwrap();
    vcx.run_until_parked();
    w.update(&mut vcx, |e, _, _| {
        let l = e.view.layout.as_ref().unwrap();
        let n = e.buffer.len_lines();
        assert_eq!(l.scroll_y, l.max_scroll);
        let (first, last) = super::painted_range(&l.geometry, l.scroll_y, l.bounds.size.height, n);
        assert_eq!(last, n, "the end is in view");
        for line in first..last {
            let pl = l.lines.iter().find(|pl| pl.line == line).expect("painted");
            assert_eq!(l.geometry.rows(line), pl.rows.count().max(1), "line {line}");
        }
        // Drawn one row each: the view is full of lines, no gaps.
        assert!(last - first > 10, "{first}..{last}");
    })
    .unwrap();
}

#[test]
fn quads_are_cut_off_at_the_edge() {
    use gpui_kit::{fill, rgb, size, Bounds};
    let q = |x: f32, w: f32| {
        fill(
            Bounds::new(point(px(x), px(0.)), size(px(w), px(4.))),
            rgb(0),
        )
    };
    let mut qs = vec![q(0., 50.), q(80., 40.), q(120., 10.), q(10., 20.)];
    super::clip_right(&mut qs, px(100.));
    let rights: Vec<_> = qs.iter().map(|q| q.bounds.right()).collect();
    assert_eq!(rights, [px(50.), px(100.), px(120.), px(30.)]);
    assert_eq!(qs[2].bounds.size.width, px(0.), "wholly past: nothing");
}

/// Every edit puts the rows of wrapped lines back to estimates. Typing
/// must still leave the caret's line where it is on screen, whatever
/// the estimates of the lines above it are off by.
#[gpui_kit::test]
fn typing_holds_the_carets_line_on_screen(cx: &mut TestAppContext) {
    // The caret's line's top, from the top of the view.
    let y = |e: &Editor| {
        let l = e.view.layout.as_ref().unwrap();
        f32::from(px(l.geometry.y_of(e.buffer.line_of(e.view.caret))) - l.scroll_y)
    };
    for para in [
        "illi till fill ".repeat(30),
        "WOMWM MAWMW ".repeat(30),
        "word and more text ".repeat(20),
    ] {
        let (w, mut vcx) = painted(cx, &format!("{para}\n\n").repeat(60));
        for nth in [0, 2, 6, 8] {
            w.update(&mut vcx, |e, _, cx| {
                e.move_to(0, false, false);
                e.view.follow_caret = false;
                e.view.scroll_y = px(1500. + 100. * nth as f32);
                cx.notify();
            })
            .unwrap();
            redraw(w, &mut vcx);
            // As a click: the caret goes to the end of a line in view.
            w.update(&mut vcx, |e, _, _| {
                let l = e.view.layout.as_ref().unwrap();
                // The first is cut off at the top.
                let line = l.lines[nth + 2].line;
                let end = e.buffer.line_end(line);
                e.move_to(end, false, false);
            })
            .unwrap();
            redraw(w, &mut vcx);
            let before = w.update(&mut vcx, |e, _, _| y(e)).unwrap();
            for text in ["a", "b", " "] {
                w.update(&mut vcx, |e, _, _| e.insert(text, false)).unwrap();
                redraw(w, &mut vcx);
                let now = w.update(&mut vcx, |e, _, _| y(e)).unwrap();
                assert!((now - before).abs() < 0.5, "{before} then {now}");
            }
            // Enter goes down by the line's own height, no more.
            let h = w
                .update(&mut vcx, |e, _, _| {
                    let line = e.buffer.line_of(e.view.caret);
                    let h = e.view.layout.as_ref().unwrap().geometry.height(line);
                    e.insert("\n", true);
                    h
                })
                .unwrap();
            redraw(w, &mut vcx);
            let now = w.update(&mut vcx, |e, _, _| y(e)).unwrap();
            assert!((now - before - h).abs() < 0.5, "{before} + {h}, not {now}");
        }
    }
}

/// The same at either end of the Document, where the estimates would
/// put the scroll offset past the end (found by the Neon review).
#[gpui_kit::test]
fn typing_holds_the_view_at_the_documents_ends(cx: &mut TestAppContext) {
    let top = |e: &Editor, line: usize| {
        let l = e.view.layout.as_ref().unwrap();
        f32::from(px(l.geometry.y_of(line)) - l.scroll_y)
    };
    for para in ["WOMWM MAWMW ".repeat(30), "illi till fill ".repeat(30)] {
        let (w, mut vcx) = painted(cx, &format!("{para}\n\n").repeat(60));
        for (scroll, nth) in [(0., 4), (0., 0), (1e6, 1), (1e6, 4)] {
            w.update(&mut vcx, |e, _, cx| {
                e.move_to(0, false, false);
                e.view.follow_caret = false;
                e.view.scroll_y = px(scroll);
                cx.notify();
            })
            .unwrap();
            redraw(w, &mut vcx);
            let (line, at) = w
                .update(&mut vcx, |e, _, _| {
                    let l = e.view.layout.as_ref().unwrap();
                    let line = l.lines[nth].line;
                    let start = e.buffer.line_start(line);
                    // In a row that is in view.
                    let end = e.buffer.line_end(line);
                    let scroll = e.view.scroll_y;
                    e.move_to(if scroll > px(0.) { end } else { start }, false, false);
                    (line, scroll)
                })
                .unwrap();
            redraw(w, &mut vcx);
            let before = w.update(&mut vcx, |e, _, _| top(e, line)).unwrap();
            w.update(&mut vcx, |e, _, _| e.insert("a", false)).unwrap();
            redraw(w, &mut vcx);
            w.update(&mut vcx, |e, _, _| {
                let now = top(e, line);
                assert!(
                    (now - before).abs() < 0.5,
                    "line {line} at {at:?}: {before} then {now}"
                );
            })
            .unwrap();
        }
    }
}

/// An edit that starts above the caret's line holds the top line: the
/// lines above stay, and the caret's moves up (found by the Neon
/// review).
#[gpui_kit::test]
fn deleting_above_the_carets_line_holds_the_top_line(cx: &mut TestAppContext) {
    for nl in ["\n", "\r\n"] {
        let (w, mut vcx) = painted(cx, &format!("line{nl}{nl}").repeat(200));
        w.update(&mut vcx, |e, _, cx| {
            e.move_to(0, false, false);
            e.view.follow_caret = false;
            e.view.scroll_y = px(1000.);
            cx.notify();
        })
        .unwrap();
        redraw(w, &mut vcx);
        // Backspace onto the empty line above, then a selection from
        // the start of an earlier line.
        for back in [1, 4] {
            let before = w
                .update(&mut vcx, |e, _, _| {
                    let l = e.view.layout.as_ref().unwrap();
                    let line = (l.lines[10].line..)
                        .find(|&l| e.buffer.line_end(l) > e.buffer.line_start(l))
                        .unwrap();
                    let at = e.buffer.line_start(line);
                    e.move_to(e.buffer.line_start(line - back), false, false);
                    e.move_to(at, true, false);
                    e.view.scroll_y
                })
                .unwrap();
            redraw(w, &mut vcx);
            w.update(&mut vcx, |e, _, _| e.delete(false)).unwrap();
            redraw(w, &mut vcx);
            let now = w.update(&mut vcx, |e, _, _| e.view.scroll_y).unwrap();
            assert_eq!(now, before, "{back} lines deleted, {nl:?}");
        }
    }
}

/// Typing that changes the lines above (closing a code fence stops
/// them wrapping) holds the caret's line, not the top one.
#[gpui_kit::test]
fn typing_holds_the_carets_line_when_those_above_change(cx: &mut TestAppContext) {
    let para = "word and more text ".repeat(20);
    // A fence opened above the caret's line, which is one ~ short of
    // closing it.
    let mut doc = format!("{para}\n\n").repeat(39);
    doc.push_str(&format!("~~~\n{para}\n\n{para}\n\n~~"));
    let at = doc.len();
    doc.push_str(&format!("\n\n{para}").repeat(40));
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, _| e.move_to(at, false, false))
        .unwrap();
    redraw(w, &mut vcx);
    let y = |e: &Editor| {
        let l = e.view.layout.as_ref().unwrap();
        f32::from(px(l.geometry.y_of(e.buffer.line_of(e.view.caret))) - l.scroll_y)
    };
    let before = w.update(&mut vcx, |e, _, _| y(e)).unwrap();
    w.update(&mut vcx, |e, _, _| e.insert("~", false)).unwrap();
    redraw(w, &mut vcx);
    let now = w.update(&mut vcx, |e, _, _| y(e)).unwrap();
    assert!((now - before).abs() < 0.5, "{before} then {now}");
}

/// Neon: at the top of a Document, text pasted (or a line break typed)
/// at its start stays in view: the top line's anchor stays before it.
#[gpui_kit::test]
fn text_inserted_at_the_top_line_start_stays_in_view(cx: &mut TestAppContext) {
    let doc = "line\n".repeat(200);
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, cx| {
        e.move_to(0, false, false);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    assert_eq!(
        w.update(&mut vcx, |e, _, _| e.view.scroll_y).unwrap(),
        px(0.)
    );
    for text in ["pasted\n".repeat(5), "\n".to_string()] {
        w.update(&mut vcx, |e, _, cx| {
            e.move_to(0, false, false);
            e.insert(&text, true);
            cx.notify();
        })
        .unwrap();
        redraw(w, &mut vcx);
        w.update(&mut vcx, |e, _, _| {
            assert_eq!(e.view.scroll_y, px(0.), "after inserting {text:?}");
            assert_eq!(e.view.layout.as_ref().unwrap().lines[0].line, 0);
        })
        .unwrap();
    }
}

/// PRD 3: Enter in a 50,000-line Document builds the estimated
/// geometry again (a line came), in one O(lines) pass that costs a
/// small part of a frame. (Parsing the edit is budgeted elsewhere.)
#[gpui_kit::test]
fn a_new_line_in_a_large_document_rebuilds_geometry_within_budget(cx: &mut TestAppContext) {
    let mut doc = String::new();
    for i in 0..5_000 {
        doc.push_str(&format!("## Section *{i}*\n\n"));
        for _ in 0..4 {
            doc.push_str(&"word ".repeat(50));
            doc.push_str("\n\n");
        }
    }
    assert!(doc.lines().count() >= 50_000);
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, cx| {
        e.move_to(doc.len() / 2, false, false);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    let budget = std::time::Duration::from_millis(if cfg!(debug_assertions) { 20 } else { 2 });
    let mut times = vec![];
    for _ in 0..9 {
        w.update(&mut vcx, |e, _, cx| {
            let before = e.geometry_rc();
            e.insert("\n", true);
            // The edit parsed (not timed here)...
            e.line_view(0);
            // ...then the geometry, as the next paint asks for it.
            let t = std::time::Instant::now();
            let after = e.geometry_rc();
            times.push(t.elapsed());
            assert!(!std::rc::Rc::ptr_eq(&before, &after), "built again");
            cx.notify();
        })
        .unwrap();
        vcx.run_until_parked();
    }
    times.sort();
    let median = times[times.len() / 2];
    eprintln!("geometry rebuilds: {times:?}");
    assert!(median < budget, "{median:?} (budget {budget:?})");
}

/// Revealing syntax at the caret widens a line, which may then wrap to
/// more rows: the geometry follows what is painted.
#[gpui_kit::test]
fn revealed_syntax_rewraps_its_line(cx: &mut TestAppContext) {
    let doc = format!("{}\n\nend\n", "**bold** ".repeat(70));
    let (w, mut vcx) = painted(cx, &doc);
    let rows = |w: WindowHandle<Editor>, vcx: &mut VisualTestContext| {
        w.update(vcx, |e, _, _| {
            let l = e.view.layout.as_ref().unwrap();
            for pl in &l.lines {
                assert_eq!(l.geometry.rows(pl.line), pl.rows.count().max(1));
            }
            rows_of(e, 0).len()
        })
        .unwrap()
    };
    let hidden = rows(w, &mut vcx);
    // A selection across the line reveals every token's delimiters.
    w.update(&mut vcx, |e, _, _| {
        e.move_to(0, false, false);
        e.move_to(e.buffer.line_end(0), true, false);
    })
    .unwrap();
    redraw(w, &mut vcx);
    let shown = rows(w, &mut vcx);
    assert!(shown > hidden, "{shown} rows with syntax, {hidden} without");
}

/// A fenced code block with a line far wider than the text column, then a
/// short one: lines 3 and 4.
fn code_doc() -> String {
    let long = format!("let x = {};", "word_".repeat(60));
    format!("para\n\n```rust\n{long}\nshort\n```\n\nend\n")
}

/// The sideways scroll key of the code block starting at byte `start`.
fn code(start: usize) -> super::BlockKey {
    (super::Sideways::Code, start)
}

/// How far the painted code block `key` can be scrolled sideways.
fn code_max(e: &Editor, key: super::BlockKey) -> Option<Pixels> {
    let l = e.view.layout.as_ref().expect("painted");
    l.wides.iter().find(|w| w.key == key).map(|w| w.max_x)
}

#[gpui_kit::test]
fn a_long_code_line_scrolls_sideways_to_the_caret(cx: &mut TestAppContext) {
    let doc = code_doc();
    let key = code(doc.find("```").unwrap());
    let (w, mut vcx) = painted(cx, &doc);
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, cx| {
        assert_eq!(e.scrolled_to(key), px(0.));
        assert!(code_max(e, key).unwrap() > px(100.));
        // To the end of the long line, typing there.
        let end = e.buffer.line_end(3);
        e.move_to(end, false, false);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, window, _| {
        let (x, max) = (e.scrolled_to(key), code_max(e, key).unwrap());
        assert!(x > max - px(60.) && x <= max, "{x} of {max}");
        // The caret shows, and the line is drawn as far scrolled.
        let (_, at) = e.point_at(3, e.view.caret, window);
        assert!(at > px(0.) && at < px(e.view.column.width), "{at}");
        assert_eq!(line_of(e, 3).side.map(|s| s.0), Some(x));
        assert_eq!(line_of(e, 4).side.map(|s| s.0), Some(x), "the block as one");
        // A click goes by what shows.
        let p = on_row(e, 3, 0, at - px(10.));
        let o = e.offset_at_point(p).unwrap();
        assert!(o < e.view.caret && o + 3 >= e.view.caret, "{o}");
        // Past what shows: no character, and the caret at its edge.
        let past = on_row(e, 3, 0, px(e.view.column.width + 30.));
        assert_eq!(e.char_at_point(past), None);
        assert!(e.offset_at_point(past).unwrap() <= e.view.caret);
        // Home takes it back.
        let start = e.buffer.line_start(3);
        e.move_to(start, false, false);
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| assert_eq!(e.scrolled_to(key), px(0.)))
        .unwrap();
}

#[gpui_kit::test]
fn the_wheel_and_the_bar_scroll_a_wide_code_block(cx: &mut TestAppContext) {
    let doc = code_doc();
    let key = code(doc.find("```").unwrap());
    let (w, mut vcx) = painted(cx, &doc);
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        // Over its short line, which scrolls with the rest.
        let p = on_row(e, 4, 0, px(10.));
        assert!(e.wheel_sideways(p, px(-50.)));
        assert_eq!(e.scrolled_to(key), px(50.));
        // Not over the text after it.
        assert!(!e.wheel_sideways(on_row(e, 7, 0, px(10.)), px(-50.)));
    })
    .unwrap();
    redraw(w, &mut vcx);
    let (thumb, room, max) = w
        .update(&mut vcx, |e, _, _| {
            assert_eq!(line_of(e, 3).side.map(|s| s.0), Some(px(50.)));
            let l = e.view.layout.as_ref().unwrap();
            let b = l.wides.iter().find(|b| b.key == key).unwrap();
            // Inside the block: the line below keeps its clicks.
            assert!(b.bar.track.bottom() <= b.bottom);
            let room = b.right - b.left - b.bar.thumb.size.width;
            (b.bar.thumb.center(), room, b.max_x)
        })
        .unwrap();
    vcx.simulate_mouse_down(thumb, MouseButton::Left, Modifiers::none());
    let end = point(thumb.x + room * 2., thumb.y);
    vcx.simulate_mouse_move(end, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(e.scrolled_to(key), max);
        assert!(e.side_bar_drag.is_none());
        assert_eq!(
            e.view.caret,
            e.buffer.len_bytes(),
            "the press was the bar's"
        );
    })
    .unwrap();
    // In Reading Mode too.
    w.update(&mut vcx, |e, _, cx| {
        e.view.mode = crate::live::ViewMode::Reading;
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        let p = on_row(e, 4, 0, px(10.));
        assert!(e.wheel_sideways(p, px(30.)));
        assert_eq!(e.scrolled_to(key), max - px(30.));
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_code_block_is_as_wide_as_its_widest_line_out_of_view(cx: &mut TestAppContext) {
    let long = "x".repeat(300);
    let short = "short\n".repeat(400);
    let doc = format!("```\n{short}{long}\n```\n");
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, cx| {
        e.move_to(0, false, false);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        let l = e.view.layout.as_ref().unwrap();
        assert!(
            l.lines.iter().all(|pl| pl.line < 400),
            "the long line is out of view"
        );
        assert!(code_max(e, code(0)).unwrap() > px(100.));
    })
    .unwrap();
}

#[gpui_kit::test]
fn an_indented_code_block_scrolls_as_one(cx: &mut TestAppContext) {
    let long = "y".repeat(200);
    let doc = format!("para\n\n    {long}\n    short\n\nend\n");
    let (w, mut vcx) = painted(cx, &doc);
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        let p = on_row(e, 3, 0, px(10.));
        assert!(e.wheel_sideways(p, px(-40.)));
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(line_of(e, 2).side.map(|s| s.0), Some(px(40.)));
        assert_eq!(line_of(e, 3).side.map(|s| s.0), Some(px(40.)));
    })
    .unwrap();
}

/// Neon: a line inserted at a wide block's first byte pushes the block
/// down, and it kept its sideways scroll at the byte the new line took.
#[gpui_kit::test]
fn a_line_inserted_at_a_wide_blocks_start_keeps_its_sideways_scroll(cx: &mut TestAppContext) {
    let doc = wide_doc();
    let (w, mut vcx) = painted(cx, &doc);
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        let a = doc.find('|').unwrap();
        e.scroll_side_to(table(a), px(50.));
        e.replace_raw(a..a, "\n", true);
        assert_eq!(e.scrolled_to(table(a + 1)), px(50.));
        assert_eq!(e.scrolled_to(table(a)), px(0.));
        // Text typed there joins the block's first line, which still
        // starts there.
        e.undo();
        e.scroll_side_to(table(a), px(50.));
        e.replace_raw(a..a, "x", true);
        assert_eq!(e.scrolled_to(table(a)), px(50.));
    })
    .unwrap();
}

/// Neon: Up and Down keep the caret's column as it shows, though the
/// block is scrolled past it; and how far a line is scrolled is never
/// more than its block now goes.
#[gpui_kit::test]
fn a_caret_scrolled_out_of_view_keeps_its_column(cx: &mut TestAppContext) {
    let doc = code_doc();
    let key = code(doc.find("```").unwrap());
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, cx| {
        let short = e.buffer.line_start(4);
        e.move_to(short, false, false);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        assert!(e.wheel_sideways(on_row(e, 4, 0, px(10.)), px(-300.)));
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, window, _| {
        e.vertical(-1, false, window);
        assert_eq!(e.view.caret, e.buffer.line_start(3));
        // The long line cut short, the block fits: nothing is scrolled,
        // though the scroll is still kept.
        let long = e.buffer.line_start(3) + 8..e.buffer.line_end(3);
        e.replace_raw(long, "", true);
        assert!(e.view.layout.is_none());
        assert!(e.scrolled_to(key) > px(0.));
        let start = e.buffer.line_start(4);
        assert_eq!(e.point_at(4, start, window).1, px(0.));
    })
    .unwrap();
}

/// Neon: a fence's info string wider than the column shows only while the
/// caret is in its block, and the block is as wide as what shows.
#[gpui_kit::test]
fn a_long_fence_widens_its_block_only_while_it_shows(cx: &mut TestAppContext) {
    let doc = format!(
        "para\n\n```rust {}\nshort\n```\n\nend\n",
        "attr ".repeat(40)
    );
    let key = code(doc.find("```").unwrap());
    let (w, mut vcx) = painted(cx, &doc);
    let max = |w: WindowHandle<Editor>, vcx: &mut VisualTestContext, at: usize| {
        w.update(vcx, |e: &mut Editor, _, cx| {
            e.move_to(at, false, false);
            cx.notify();
        })
        .unwrap();
        redraw(w, vcx);
        w.update(vcx, |e, _, _| code_max(e, key)).unwrap()
    };
    let inside = doc.find("short").unwrap();
    assert!(max(w, &mut vcx, inside).is_some(), "the fence shows");
    assert_eq!(max(w, &mut vcx, doc.len()), None, "hidden, it fits");
    assert!(max(w, &mut vcx, inside).is_some());
}

/// Neon: in a pane too narrow to show any of a code block's text, it does
/// not scroll, and following the caret does nothing.
#[gpui_kit::test]
fn a_code_block_in_a_pane_too_narrow_does_not_scroll(cx: &mut TestAppContext) {
    let doc = code_doc();
    let (w, mut vcx) = painted(cx, &doc);
    vcx.simulate_resize(gpui_kit::size(px(30.), px(600.)));
    w.update(&mut vcx, |e, _, cx| {
        let end = e.buffer.line_end(3);
        e.move_to(end, false, false);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        assert!(e.view.layout.as_ref().unwrap().wides.is_empty());
        assert_eq!(line_of(e, 3).side, None);
        assert_eq!(e.scrolled_to(code(doc.find("```").unwrap())), px(0.));
    })
    .unwrap();
}

/// Neon: in a pane too narrow to show any of it, a wide Diagram has no
/// scrollbar, and nothing scrolls sideways.
#[gpui_kit::test]
fn a_diagram_in_a_pane_too_narrow_does_not_scroll(cx: &mut TestAppContext) {
    let chain = (b'B'..=b'P')
        .map(|c| (c as char).to_string())
        .collect::<Vec<_>>()
        .join(" --> ");
    let doc = format!("top\n\n```mermaid\nflowchart LR\n    A --> {chain}\n```\n\nend\n");
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, _| {
        e.set_view_mode(crate::live::ViewMode::Reading)
    })
    .unwrap();
    for _ in 0..3 {
        redraw(w, &mut vcx);
        vcx.executor().advance_clock(crate::diagrams::PAUSE * 2);
        vcx.run_until_parked();
    }
    let wides = |w: WindowHandle<Editor>, vcx: &mut VisualTestContext| {
        w.update(vcx, |e, _, _| e.view.layout.as_ref().unwrap().wides.len())
            .unwrap()
    };
    assert_eq!(wides(w, &mut vcx), 1, "wide in a wide pane");
    vcx.simulate_resize(gpui_kit::size(px(30.), px(600.)));
    redraw(w, &mut vcx);
    assert_eq!(wides(w, &mut vcx), 0);
}

/// The code block starting at `start`'s box, as painted.
fn code_box(e: &Editor, start: usize) -> &super::CodeBox {
    let l = e.view.layout.as_ref().expect("painted");
    l.code_boxes
        .iter()
        .find(|b| b.block.start == start)
        .expect("a code box")
}

#[gpui_kit::test]
fn the_wrap_button_wraps_a_wide_code_block_and_unwraps_it(cx: &mut TestAppContext) {
    let doc = code_doc();
    let start = doc.find("```").unwrap();
    let (w, mut vcx) = painted(cx, &doc);
    redraw(w, &mut vcx);
    let button = w
        .update(&mut vcx, |e, _, _| {
            e.scroll_side_to(code(start), px(40.));
            code_box(e, start)
                .wrap
                .expect("offered: a line is too wide")
                .center()
        })
        .unwrap();
    // Hovered, the buttons show; a click on it wraps.
    vcx.simulate_mouse_move(button, None, Modifiers::none());
    vcx.simulate_click(button, Modifiers::none());
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        let pl = line_of(e, 3);
        assert!(pl.rows.count() > 1, "wrapped");
        assert_eq!(pl.side, None);
        assert!(e.view.layout.as_ref().unwrap().wides.is_empty());
        assert!(code_box(e, start).wrap.is_some(), "offered, to unwrap");
        assert_eq!(e.scrolled_to(code(start)), px(0.), "its scroll goes");
        assert_eq!(e.view.caret, doc.len(), "the click was the button's");
        assert_eq!(e.buffer.text(), doc, "nothing of the text changes");
    })
    .unwrap();
    let button = w
        .update(&mut vcx, |e, _, _| {
            code_box(e, start).wrap.unwrap().center()
        })
        .unwrap();
    vcx.simulate_click(button, Modifiers::none());
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        assert_eq!(line_of(e, 3).rows.count(), 1);
        assert!(code_max(e, code(start)).is_some(), "it scrolls again");
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_code_block_that_fits_offers_no_wrap(cx: &mut TestAppContext) {
    let doc = "para\n\n```\nshort\n```\n\nend\n";
    let (w, mut vcx) = painted(cx, doc);
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        let b = code_box(e, doc.find("```").unwrap());
        assert!(b.button.is_some() && b.wrap.is_none());
    })
    .unwrap();
}

/// A narrow pane drops the Wrap button before the Copy button.
#[test]
fn a_narrow_header_drops_wrap_before_copy() {
    let place = |w: f32, open| {
        let mut b = super::CodeBox {
            block: 0..10,
            left: px(0.),
            right: px(w),
            top: px(0.),
            bottom: px(22.),
            button: None,
            menu: None,
            open: None,
            wrap: None,
            wraps: false,
        };
        b.place_buttons(px(0.), px(22.), px(50.), Some(px(60.)), open);
        let all = [b.wrap, b.open, b.button, b.menu];
        let shown: Vec<_> = all.into_iter().flatten().collect();
        assert!(shown.iter().all(|b| b.left() >= px(0.)), "{shown:?}");
        assert!(shown.is_sorted_by(|a, b| a.right() < b.left()), "{shown:?}");
        all.map(|b| b.is_some())
    };
    // A Diagram: Wrap goes first, then Open, then the menu.
    let (drawn, plain) = (Some(px(40.)), None);
    assert_eq!(place(220., drawn), [true, true, true, true]);
    assert_eq!(place(150., drawn), [false, true, true, true]);
    assert_eq!(place(100., drawn), [false, false, true, true]);
    assert_eq!(place(60., drawn), [false, false, true, false]);
    assert_eq!(place(200., plain), [true, false, true, false]);
    assert_eq!(place(80., plain), [false, false, true, false]);
    assert_eq!(place(40., plain), [false; 4]);
}

#[gpui_kit::test]
fn a_wrapped_code_lines_rows_start_under_its_indentation(cx: &mut TestAppContext) {
    let doc = format!("```\n        {}\n```\n", "word ".repeat(60));
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, cx| {
        assert!(e.toggle_code_wrap(0));
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        let rows = &line_of(e, 1).rows;
        assert!(rows.count() > 1);
        let (_, under) = rows.position(8);
        assert_eq!(rows.row_x(1), under);
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_wrapped_code_block_stays_wrapped_through_edits(cx: &mut TestAppContext) {
    let doc = code_doc();
    let start = doc.find("```").unwrap();
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, cx| {
        assert!(e.toggle_code_wrap(start + 4));
        // A line above it, and one at its first byte.
        e.replace_raw(0..0, "new\n", true);
        e.replace_raw(start + 4..start + 4, "\n", true);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        assert!(line_of(e, 5).rows.count() > 1, "still wrapped");
    })
    .unwrap();
}

/// The lines of a wrapped block out of view are estimated in rows, as
/// prose is, so the scrollbar is right before they are drawn.
#[gpui_kit::test]
fn a_wrapped_code_blocks_lines_out_of_view_are_estimated_wrapped(cx: &mut TestAppContext) {
    let long = "x ".repeat(200);
    let doc = format!("```\n{}```\n", format!("{long}\n").repeat(300));
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, cx| {
        e.move_to(0, false, false);
        assert_eq!(e.geometry().rows(290), 1);
        assert!(e.toggle_code_wrap(0));
        assert!(e.geometry().rows(290) > 1);
        cx.notify();
    })
    .unwrap();
}

#[gpui_kit::test]
fn wrap_code_block_acts_on_the_carets_block(cx: &mut TestAppContext) {
    let long = "y".repeat(200);
    let doc = format!("para\n\n    {long}\n    short\n\nend\n");
    let (w, mut vcx) = painted(cx, &doc);
    let focus = w
        .update(&mut vcx, |e, _, _| {
            // Not outside a code block.
            assert!(!e.caret_in_wrappable_code());
            e.move_to(doc.find("short").unwrap(), false, false);
            assert!(e.caret_in_wrappable_code());
            e.view.focus.clone()
        })
        .unwrap();
    vcx.update(|window, cx| focus.dispatch_action(&crate::edit::WrapCodeBlock, window, cx));
    vcx.run_until_parked();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        assert!(line_of(e, 2).rows.count() > 1, "an indented block wraps");
        assert_eq!(
            e.view.a11y_notice.as_ref().map(|n| n.1.as_str()),
            Some("Code block wrapped")
        );
        // Source Mode wraps all code: nothing to toggle.
        e.view.mode = crate::live::ViewMode::Source;
        assert!(!e.caret_in_wrappable_code());
        assert!(!e.toggle_code_wrap(e.view.caret));
    })
    .unwrap();
}

/// Neon: a Diagram whose picture hides its source offers no Wrap button,
/// though the view wrapped its source; and whether the picture hides it is
/// known from the caret as it is, before the next paint.
#[gpui_kit::test]
fn a_diagram_showing_its_picture_offers_no_wrap(cx: &mut TestAppContext) {
    let src = format!("flowchart LR\n    A[{}] --> B[b]\n", "long ".repeat(40));
    let doc = format!("go\n\n```mermaid\n{src}```\n\nend\n");
    let start = doc.find("```").unwrap();
    let (w, mut vcx) = painted(cx, &doc);
    // Its source shows while the caret is in it: wrap it there.
    w.update(&mut vcx, |e, _, _| {
        e.move_to(doc.find("flowchart").unwrap(), false, false);
        assert!(e.toggle_code_wrap(e.view.caret));
        e.move_to(doc.len(), false, false);
    })
    .unwrap();
    // Let its picture be drawn in the background.
    for _ in 0..3 {
        redraw(w, &mut vcx);
        vcx.executor().advance_clock(crate::diagrams::PAUSE * 2);
        vcx.run_until_parked();
    }
    w.update(&mut vcx, |e, _, _| {
        assert!(e.hides_source(3), "its picture shows");
        let b = code_box(e, start);
        assert!(b.wrap.is_none() && !b.wraps, "no Unwrap over the picture");
        // The caret back in it, its source shows, before any paint.
        e.move_to(doc.find("flowchart").unwrap(), false, false);
        assert!(!e.hides_source(3));
        assert!(e.caret_in_wrappable_code());
    })
    .unwrap();
}

/// The wrapped blocks are found from the ones wrapped, in order.
#[gpui_kit::test]
fn wrapped_code_lines_are_the_wrapped_blocks(cx: &mut TestAppContext) {
    let doc = "```\na\n```\n\n```\nb\n```\n\n```\nc\n```\n";
    let (w, mut vcx) = painted(cx, doc);
    w.update(&mut vcx, |e, _, _| {
        assert!(e.wrapped_code_lines().is_empty());
        assert!(e.toggle_code_wrap(doc.find('c').unwrap()));
        assert!(e.toggle_code_wrap(doc.find('a').unwrap()));
        assert_eq!(e.wrapped_code_lines(), [0..3, 8..11]);
        assert!(e.toggle_code_wrap(doc.find('a').unwrap()));
        assert_eq!(e.wrapped_code_lines(), vec![(8..11)]);
    })
    .unwrap();
}

/// A table shown as raw text, while a selection reaches across its cells,
/// scrolls sideways as its grid does, under the same key, following the
/// caret: it is not cut off at the window's edge.
#[gpui_kit::test]
fn a_raw_table_scrolls_sideways_with_the_caret(cx: &mut TestAppContext) {
    let long = "word ".repeat(80);
    let doc = format!(
        "| a | b |\n|---|---|\n| {} | end |\n\nafter\n",
        long.trim_end()
    );
    let (w, mut vcx) = painted(cx, &doc);
    w.update(&mut vcx, |e, _, cx| {
        e.move_to(doc.find("a |").unwrap(), false, false);
        e.move_to(doc.find("end").unwrap() + 3, true, false);
        assert!(e.line_view(2).table.is_none(), "raw");
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        let (x, right) = line_of(e, 2).side.expect("scrolls sideways");
        assert!(x > px(0.), "scrolled to the caret: {x:?}");
        let l = e.view.layout.as_ref().unwrap();
        assert!(l.wides.iter().any(|w| w.key == table(0)));
        assert!(e.scrolled_to(table(0)) > px(0.));
        // Its first line, unscrolled text and all, scrolls with it.
        assert_eq!(line_of(e, 0).side.map(|s| s.1), Some(right));
        // Neon: cut off where its text starts, with no code block's inset,
        // and its scrollbar under its last row, not over it.
        let l = e.view.layout.as_ref().unwrap();
        let w = l.wides.iter().find(|w| w.key == table(0)).unwrap();
        assert_eq!(w.left, l.text_left);
        assert!(w.bar.track.top() >= w.bottom.min(l.bounds.bottom() - px(9.)));
    })
    .unwrap();
    // Neon: back to a grid that fits, it is not scrolled, nor is it when
    // it shows raw again with the caret out of it.
    w.update(&mut vcx, |e, _, cx| {
        e.move_to(doc.find("after").unwrap(), false, false);
        cx.notify();
    })
    .unwrap();
    redraw(w, &mut vcx);
    w.update(&mut vcx, |e, _, _| {
        assert!(e.line_view(2).table.is_some(), "a grid");
        assert_eq!(e.scrolled_to(table(0)), px(0.));
    })
    .unwrap();
}

/// Neon: a raw table's width follows what its caret and selection reveal
/// of it, a link's address among them, not the width first measured; and
/// a short line of it scrolls as far as its painted rows do.
#[gpui_kit::test]
fn a_raw_tables_width_follows_what_shows(cx: &mut TestAppContext) {
    let url = format!("https://e.com/{}", "x".repeat(300));
    let link = format!("| [l]({url}) | b |\n");
    let doc = format!(
        "| a | b |\n|---|---|\n{}| {} | z |\n| c | d |\n\nafter\n",
        link.repeat(4),
        "W".repeat(100)
    );
    let (w, mut vcx) = painted(cx, &doc);
    let select = |w: WindowHandle<Editor>, vcx: &mut VisualTestContext, from: usize, to: usize| {
        w.update(vcx, |e, _, cx| {
            e.move_to(from, false, false);
            e.move_to(to, true, false);
            cx.notify();
        })
        .unwrap();
        redraw(w, vcx);
        redraw(w, vcx);
    };
    let c = doc.find("| c").unwrap() + 2;
    let max = |w: WindowHandle<Editor>, vcx: &mut VisualTestContext| {
        w.update(vcx, |e, _, _| {
            let l = e.view.layout.as_ref().unwrap();
            l.wides.iter().find(|w| w.key == table(0)).map(|w| w.max_x)
        })
        .unwrap()
    };
    // From the first link: its address shows.
    select(w, &mut vcx, doc.find("[l]").unwrap() + 4, c + 4);
    let wide = max(w, &mut vcx).unwrap();
    // Across the last row's cells only: the addresses are hidden again.
    select(w, &mut vcx, c, c + 4);
    let narrow = max(w, &mut vcx).expect("the Ws are wide");
    assert!(wide > narrow + px(100.), "{wide:?} {narrow:?}");
    // Scrolled, its short last row scrolls as far as the Ws' row.
    w.update(&mut vcx, |e, window, _| {
        e.scroll_side_to(table(0), narrow);
        let last = e.buffer.line_of(c);
        let view = e.line_view(last);
        assert_eq!(e.side_scroll(last, &view, px(40.), window), narrow);
    })
    .unwrap();
}

/// Issue #144: nothing said that a link can be followed, nor where it goes
/// (PRD 4.3).
#[gpui_kit::test]
fn a_link_under_the_pointer_has_a_tooltip(cx: &mut TestAppContext) {
    let doc = "a [one](one.md) and [two](https://example.com)\n";
    let (w, mut vcx) = painted(cx, doc);
    w.update(&mut vcx, |e, _, _| e.move_to(0, false, false))
        .unwrap();
    redraw(w, &mut vcx);
    let mut hover = |text: &str| {
        let o = doc.find(text).unwrap() + 1;
        // Where that character is painted.
        let p = w
            .update(&mut vcx, |e, _, _| {
                (0..600).find_map(|x| {
                    let p = at(e, 0, None, x as f32);
                    (e.char_at_point(p) == Some(o)).then_some(p)
                })
            })
            .unwrap()
            .expect("painted");
        vcx.simulate_mouse_move(p, None, gpui_kit::Modifiers::none());
        vcx.run_until_parked();
        let hover = w.update(&mut vcx, |e, _, _| e.view.link_hover.clone());
        hover.unwrap().map(|(at, tip)| (at, tip.to_string()))
    };
    let how = if cfg!(target_os = "macos") {
        "⌘-click"
    } else {
        "Ctrl+Click"
    };
    let start = |s: &str| doc.find(s).unwrap();
    assert_eq!(
        hover("one"),
        Some((start("[one"), format!("{how} to follow: one.md")))
    );
    assert_eq!(
        hover("two"),
        Some((
            start("[two"),
            format!("{how} to follow: https://example.com")
        ))
    );
    assert_eq!(hover(" and"), None);
}

/// A footnote's reference in a table is narrower than its source: a
/// definition elsewhere coming or going measures the table again.
#[gpui_kit::test]
fn a_footnote_going_widens_its_column(cx: &mut TestAppContext) {
    let doc = "| a[^12345] | b |\n|---|---|\n| x | y |\n\nz\n\n[^12345]: foot\n";
    let (w, mut vcx) = painted(cx, doc);
    let width = |e: &mut Editor, window: &gpui_kit::Window| {
        let t = e.line_view(0).table.unwrap();
        super::table_columns(e, &t, window)[0]
    };
    w.update(&mut vcx, |e, window, _| {
        e.move_to(doc.find('z').unwrap(), false, false);
        let narrow = width(e, window);
        let at = doc.find("[^12345]:").unwrap();
        assert!(e.replace_range(at..doc.len(), "", true));
        e.move_to(doc.find('z').unwrap(), false, false);
        let wide = width(e, window);
        assert!(wide > narrow, "{wide} {narrow}");
        e.undo();
        e.move_to(doc.find('z').unwrap(), false, false);
        assert_eq!(width(e, window), narrow);
    })
    .unwrap();
}

/// Issue #136: a line right under a list is part of its last item, as on
/// GitHub, and was drawn at the margin as text of its own. It starts under
/// the item's text, and a click finds the character drawn there.
#[gpui_kit::test]
fn a_lazy_line_starts_under_its_items_text(cx: &mut TestAppContext) {
    let doc = "- one\n  - nested\nplain\n\nafter\n";
    let (w, mut vcx) = painted(cx, doc);
    let at = |s: &str| doc.find(s).unwrap();
    w.update(&mut vcx, |e, window, _| {
        e.move_to(at("after"), false, false);
        let x = |e: &mut Editor, line, o| f32::from(e.point_at(line, o, window).1);
        let nested = x(e, 1, at("nested"));
        assert!(nested > 0.);
        assert!((x(e, 2, at("plain")) - nested).abs() < 0.5);
        assert_eq!(x(e, 4, at("after")), 0.);
        // Its room is what is left of the column.
        let (view, _) = e.visual_line(2, window);
        let wrap = f32::from(e.wrap_width(2, &view, window).unwrap());
        assert!((wrap + nested - e.view.column.width).abs() < 0.5);
        let mid = e.offset_in_row(2, 0, px(nested) + px(1.), window);
        assert_eq!(mid, at("plain"));
        // Source Mode shows it as it is.
        e.set_view_mode(crate::live::ViewMode::Source);
        assert_eq!(e.point_at(2, at("plain"), window).1, px(0.));
    })
    .unwrap();
}
