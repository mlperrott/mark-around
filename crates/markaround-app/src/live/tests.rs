//! Tests of what is read from a Document's text for its views.

use super::ViewMode;
use crate::test_support::editor;
use crate::{Editor, LINE_H};
use gpui_kit::TestAppContext;
use markaround_text::Buffer;

/// Source Mode decorates the blocks whose Markdown it colours, and those
/// that may hold fenced code: not indented code, nor a block so long that
/// typing in it would wait for it.
#[gpui_kit::test]
fn source_mode_decorates_only_blocks_it_colours(cx: &mut TestAppContext) {
    let doc = "# Title\n\nProse.\n\n```rust\nlet a;\n```\n\n> ```rust\n> let b;\n> ```\n\n| a |\n|---|\n| b |\n\n\
               - x `c`\n\npara\n\n    indented\n";
    let w = editor(cx, doc);
    w.update(cx, |e, _, _| {
        e.set_view_mode(ViewMode::Source);
        e.live.decos.clear(); // Live Preview's, kept while they hold
        for l in 0..e.buffer.len_lines() {
            e.line_view(l);
        }
        let mut starts: Vec<usize> = e.live.decos.keys().copied().collect();
        starts.sort();
        let code = doc.find("```").unwrap();
        let quote = doc.find("> ```").unwrap();
        let starts_of = ["# Title", "Prose", "```", "> ```", "| a", "- x", "para\n"];
        assert_eq!(starts, starts_of.map(|s| doc.find(s).unwrap()));
        assert!(starts.contains(&code) && starts.contains(&quote));
        // Found by the Greptile review: a block with a fence was
        // searched again for each of its lines.
        let list = doc.find("- x").unwrap();
        assert_eq!(e.live.fenced, [(quote, true), (list, false)].into());
        // A fence typed into the list makes it one to look at.
        let x = doc.find("x `c`").unwrap();
        assert!(e.replace_range(x..x + 5, "```rust\n  let c;", true));
        let line = e.buffer.line_of(x);
        e.line_view(line);
        assert!(e.live.decos.contains_key(&(x - 2)));
        assert!(!e.live.blocks().blocks().is_empty());
    })
    .unwrap();
    let long = format!("# *T*\n\n{}", "- *x*\n".repeat(super::SOURCE_BLOCK / 6 + 1));
    let w = editor(cx, &long);
    w.update(cx, |e, _, _| {
        e.set_view_mode(ViewMode::Source);
        assert!(e.line_view(0).runs.len() > 1);
        assert_eq!(e.line_view(2).runs.len(), 1, "too long to colour");
    })
    .unwrap();
    // Neon: nor for a fence in it, whose code alone is coloured.
    let long = format!("{long}- ```rust\n  let a = 1;\n  ```\n");
    let w = editor(cx, &long);
    w.update(cx, |e, _, _| {
        e.set_view_mode(ViewMode::Source);
        assert_eq!(e.line_view(2).runs.len(), 1);
    })
    .unwrap();
}

/// Every line's drawn size agrees with its geometry.
fn assert_consistent(e: &mut Editor) {
    for line in 0..e.buffer.len_lines() {
        let tall = e.geometry().height(line) > LINE_H;
        let v = e.line_view(line);
        let big = crate::live::heading_scale(v.heading) > 1.0;
        assert_eq!(tall, big, "line {line}: {:?}", e.buffer.line_text(line));
    }
}

// Lines: 0 `# One`, 2-3 setext, 5 quoted heading, 7 indented code,
// 9 list heading, 11 `#### Four`.
const DOC: &str = "# One\n\nTitle\n=====\n\n> # Quoted\n\n    # indented code\n\n- ## Listed\n\n#### Four\ntext\n";

#[gpui_kit::test]
fn geometry_matches_line_views(cx: &mut TestAppContext) {
    let w = editor(cx, DOC);
    w.update(cx, |e, _, _| {
        assert_consistent(e);
        // The setext underline and nested headings are normal height.
        assert_eq!(e.geometry().height(3), LINE_H);
        assert_eq!(e.geometry().height(5), LINE_H);
        assert_eq!(e.geometry().height(7), LINE_H);
        assert_eq!(e.geometry().height(9), LINE_H);
        assert!(e.geometry().height(2) > LINE_H);
    })
    .unwrap();
}

#[gpui_kit::test]
fn indented_code_renders_as_code(cx: &mut TestAppContext) {
    let w = editor(cx, DOC);
    w.update(cx, |e, _, _| {
        let v = e.line_view(7);
        assert!(v.code_block);
        assert_eq!(v.heading, None);
        assert_eq!(v.display, "    # indented code");
    })
    .unwrap();
}

#[gpui_kit::test]
fn index_follows_edits_undo_and_mode_switches(cx: &mut TestAppContext) {
    let w = editor(cx, DOC);
    w.update(cx, |e, _, _| {
        assert_consistent(e);
        // A fast-path edit inside a heading, then one that adds a line.
        e.move_to(3, false, false);
        e.insert("x", false);
        assert_consistent(e);
        e.insert("\n\n## New\n", true);
        assert_consistent(e);
        assert!(e.geometry().height(2) > LINE_H);
        e.undo();
        assert_consistent(e);
        e.toggle_view_mode();
        assert_eq!(e.view.mode, ViewMode::Source);
        assert_eq!(e.geometry().height(0), LINE_H);
        e.insert("#", true);
        e.toggle_view_mode();
        assert_consistent(e);
    })
    .unwrap();
}

/// The a11y tree is the one a fresh parse of the text gives.
fn assert_a11y_fresh(e: &mut Editor) {
    let tree = e.a11y_tree();
    let text = e.buffer.text();
    let index = markaround_syntax::BlockIndex::parse(&text);
    let fresh = crate::a11y::DocumentTree::window(&e.buffer, &index, e.view.caret);
    assert_eq!(tree, fresh, "{text:?}");
}

#[gpui_kit::test]
fn the_a11y_tree_follows_edits_in_both_view_modes(cx: &mut TestAppContext) {
    let w = editor(cx, DOC);
    w.update(cx, |e, _, _| {
        assert_a11y_fresh(e);
        e.toggle_view_mode();
        assert_eq!(e.view.mode, ViewMode::Source);
        // Source Mode still draws every line at one height.
        assert_a11y_fresh(e);
        e.move_to(3, false, false);
        e.insert("x", false);
        assert_a11y_fresh(e);
        e.insert("\n\n- [ ] task\n", true);
        assert_a11y_fresh(e);
        assert!(e.a11y_tree().blocks.iter().any(|b| b.kind
            == markaround_syntax::tree::NodeKind::ListItem {
                checked: Some(false)
            }));
        assert_eq!(e.geometry().height(0), LINE_H);
        e.undo();
        assert_a11y_fresh(e);
        e.toggle_view_mode();
        assert_a11y_fresh(e);
        assert_consistent(e);
    })
    .unwrap();
}

#[gpui_kit::test]
fn switching_to_source_mode_parses_nothing_again(cx: &mut TestAppContext) {
    // Found by the Neon review: switching to Source Mode with
    // assistive technology connected parsed the Document again.
    let w = editor(cx, DOC);
    w.update(cx, |e, _, _| {
        e.a11y_tree();
        e.move_to(3, false, false);
        e.insert("x", false);
        e.toggle_view_mode();
        assert!(matches!(e.live.pending, super::Pending::One(..)));
        assert_a11y_fresh(e);
        e.toggle_view_mode();
        e.a11y_tree();
        e.toggle_view_mode();
        assert!(matches!(e.live.pending, super::Pending::Clean));
        assert_a11y_fresh(e);
    })
    .unwrap();
}

/// What a key typed in the middle of a 5 MB Document costs, with what a
/// frame then reads. `cargo test --release -p markaround-app -- --ignored
/// --nocapture typing_times`
#[gpui_kit::test]
#[ignore = "a timing"]
fn typing_times(cx: &mut TestAppContext) {
    let n = 50_000;
    let line = "some words to fill the line out to a hundred bytes or so, as prose would ";
    let docs = [
        ("paragraphs", format!("{line}\n\n").repeat(n)),
        ("one list", format!("- {line}\n").repeat(n)),
        ("one quote", format!("> {line}\n").repeat(n)),
        ("one paragraph", format!("{line}\n").repeat(n)),
        ("indented code", format!("    {line}\n").repeat(n)),
    ];
    for (name, doc) in docs {
        let w = editor(cx, &doc);
        for mode in [ViewMode::Source, ViewMode::Live] {
            w.update(cx, |e, _, _| {
                e.set_view_mode(mode);
                let mid = e.buffer.line_start(e.buffer.len_lines() / 2) + 20;
                e.move_to(mid, false, false);
                let mut took = [(); 3].map(|()| vec![]);
                for _ in 0..7 {
                    let t = std::time::Instant::now();
                    e.insert("x", false);
                    e.refresh_live();
                    took[0].push(t.elapsed());
                    let t = std::time::Instant::now();
                    let l = e.buffer.line_of(e.view.caret);
                    e.geometry();
                    for l in l - 20..l + 20 {
                        e.line_view(l);
                    }
                    took[1].push(t.elapsed());
                    let t = std::time::Instant::now();
                    e.format_flags();
                    took[2].push(t.elapsed());
                }
                let [edit, draw, ribbon] = took.map(|mut t| {
                    t.sort();
                    t[3]
                });
                println!("{name} {} bytes {} lines {} blocks, {mode:?}: edit {edit:.1?}, lines {draw:.1?}, Ribbon {ribbon:.1?}", e.buffer.len_bytes(), e.buffer.len_lines(), e.live.blocks.blocks().len());
            })
            .unwrap();
        }
    }
}

#[gpui_kit::test]
fn the_live_region_names_a_cell_when_the_caret_enters_it(cx: &mut TestAppContext) {
    let w = editor(cx, TABLE);
    w.update(cx, |e, _, _| {
        assert_eq!(e.view.mode, ViewMode::Live);
        e.move_to(0, false, false);
        assert_eq!(e.a11y_cell(), None);
        let one = TABLE.find("| 1").unwrap() + 2;
        e.move_to(one, false, false);
        let said = "1, a, column 1 of 2, row 1 of 2";
        assert_eq!(e.a11y_cell().as_deref(), Some(said));
        // Moving or typing inside the cell says nothing new.
        e.move_to(one + 1, false, false);
        assert_eq!(e.a11y_cell().as_deref(), Some(said));
        e.insert("2", false);
        assert_eq!(e.a11y_cell().as_deref(), Some(said));
        assert_eq!(e.a11y_snapshot().cell.as_deref(), Some(said));
        // Another cell is named, with its column header.
        let x = e.buffer.text().find("| x").unwrap() + 2;
        e.move_to(x + 4, false, false);
        assert_eq!(
            e.a11y_cell().as_deref(),
            Some("y, b, column 2 of 2, row 2 of 2")
        );
        // Out of the table, and in Source Mode, there is nothing to say.
        e.move_to(e.buffer.len_bytes(), false, false);
        assert_eq!(e.a11y_cell(), None);
        e.move_to(one, false, false);
        e.toggle_view_mode();
        assert_eq!(e.a11y_cell(), None);
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_selection_request_for_another_window_is_refused(cx: &mut TestAppContext) {
    // Found by the Neon review: a request made before a moved window
    // was sent mapped onto the new window's runs.
    use gpui_kit::accesskit::{TextPosition, TextSelection};
    let text: String = (0..2000).map(|i| format!("line {i}\n")).collect();
    let w = editor(cx, &text);
    w.update(cx, |e, _, _| {
        let sel = |e: &Editor| {
            let node = e.view.a11y_ids.borrow().1[0];
            let at = TextPosition {
                node,
                character_index: 1,
            };
            TextSelection {
                anchor: at,
                focus: at,
            }
        };
        let sink = || crate::a11y::tests::TestSink::default();
        e.a11y_snapshot().build(&mut sink(), &e.view.a11y_ids);
        let old = sel(e);
        let far = e.buffer.line_start(1500);
        e.move_to(far, false, false);
        let _ = e.a11y_snapshot();
        assert!(!e.a11y_select(&old));
        assert_eq!(e.view.caret, far);
        // Once sent, the new window's runs can be named.
        e.a11y_snapshot().build(&mut sink(), &e.view.a11y_ids);
        assert!(e.a11y_select(&sel(e)));
        assert_eq!(e.view.caret, e.buffer.line_start(768) + 1);
    })
    .unwrap();
}

// Lines: 0 `para`, 2 header, 3 delimiter, 4-5 body, 7 `end`.
const TABLE: &str = "para\n\n| a | **b** |\n|:--|--:|\n| 1 |\n| x | y | z |\n\nend\n";

/// Each cell's text as drawn. Its ends map back to char boundaries of
/// the line.
fn cells(e: &mut Editor, line: usize) -> Option<Vec<String>> {
    let v = e.line_view(line);
    let text = e.buffer.line_text(line);
    let t = v.table.clone()?;
    Some(
        t.cells
            .iter()
            .map(|c| {
                let (a, b) = (v.buf_of(c.disp.start), v.buf_of(c.disp.end));
                assert!(a <= b && text.is_char_boundary(a) && text.is_char_boundary(b));
                v.display.get(c.disp.clone()).unwrap_or("?").to_string()
            })
            .collect(),
    )
}

fn rendered(e: &mut Editor) -> bool {
    let r = e.line_view(2).table.is_some();
    assert_eq!(r, e.geometry().height(3) < LINE_H, "geometry agrees");
    r
}

#[gpui_kit::test]
fn tables_render_away_from_the_caret(cx: &mut TestAppContext) {
    use crate::tables::RowKind;
    let w = editor(cx, TABLE);
    w.update(cx, |e, _, _| {
        assert!(rendered(e));
        assert_eq!(e.line_view(2).table.unwrap().kind, RowKind::Header);
        assert_eq!(e.line_view(3).table.unwrap().kind, RowKind::Delimiter);
        assert_eq!(e.geometry().height(3), super::geometry::TABLE_RULE_H);
        // Cell text maps back to the text, inline syntax hidden; a
        // missing cell is empty; the Overflow Cell `z` is not drawn.
        assert_eq!(cells(e, 2).unwrap(), ["a", "b"]);
        assert_eq!(e.line_view(2).display, "| a | b |");
        assert_eq!(cells(e, 4).unwrap(), ["1", ""]);
        assert_eq!(cells(e, 5).unwrap(), ["x", "y"]);
        assert!(e.line_view(0).table.is_none());
        // The caret anywhere in the table leaves it a grid, for Cell
        // Edits; it settles into a cell (off pipes and the delimiter).
        let a = TABLE.find("a |").unwrap();
        for at in [
            6,
            7,
            8,
            TABLE.find(":--").unwrap(),
            TABLE.find("z |").unwrap() + 3,
        ] {
            e.move_to(at, false, false);
            assert!(rendered(e), "caret at {at}");
            assert_eq!(cells(e, 4).unwrap(), ["1", ""]);
            let x = e.cell_cursor().unwrap().extent().unwrap();
            assert!(
                x.contains(&e.view.caret) || x.end == e.view.caret,
                "caret at {at}"
            );
        }
        e.move_to(7, false, false);
        assert_eq!(e.view.caret, a, "off the leading pipe");
        // A selection reaching into it from outside shows it raw.
        e.move_to(0, false, false);
        e.move_to(8, true, false);
        assert!(!rendered(e));
        e.move_to(5, true, false);
        assert!(rendered(e));
        // One inside a cell doesn't; one across cells does.
        e.move_to(a, false, false);
        e.move_to(a + 1, true, false);
        assert!(rendered(e));
        e.move_to(a + 4, true, false);
        assert!(!rendered(e));
        // Nor does an IME composition in a cell; one past it does.
        e.move_to(a + 1, false, false);
        e.view.marked = Some(a..a + 1);
        assert!(rendered(e));
        e.view.marked = Some(a - 2..a + 1);
        assert!(!rendered(e));
        e.view.marked = None;
        assert!(rendered(e));
        // Source Mode draws it as text.
        e.toggle_view_mode();
        assert!(e.line_view(2).table.is_none());
        assert_eq!(e.geometry().height(3), LINE_H);
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_cell_shows_a_selection_or_composition_into_its_padding(cx: &mut TestAppContext) {
    let w = editor(cx, "| a   | b |\n|---|---|\n");
    w.update(cx, |e, _, _| {
        e.move_to(3, false, false);
        assert_eq!(cells(e, 0).unwrap(), ["a", "b"]);
        // Selected backwards from the padding: the caret is after `a`.
        e.move_to(5, false, false);
        e.move_to(3, true, false);
        assert_eq!(cells(e, 0).unwrap(), ["a  ", "b"]);
        e.move_to(3, false, false);
        e.view.marked = Some(3..5);
        assert_eq!(cells(e, 0).unwrap(), ["a  ", "b"]);
        e.view.marked = None;
    })
    .unwrap();
}

#[gpui_kit::test]
fn tables_follow_edits_and_undo(cx: &mut TestAppContext) {
    let w = editor(cx, TABLE);
    w.update(cx, |e, _, _| {
        let at_end = |e: &mut Editor| {
            let end = e.buffer.len_bytes();
            e.move_to(end, false, false);
        };
        assert_eq!(cells(e, 5).unwrap(), ["x", "y"]);
        // A one-line edit before the table (the fast path) moves it.
        e.move_to(2, false, false);
        e.insert("é", false);
        at_end(e);
        assert_eq!(cells(e, 5).unwrap(), ["x", "y"]);
        assert!(rendered(e));
        // A line added before it moves it down a line.
        e.move_to(0, false, false);
        e.insert("new\n", true);
        at_end(e);
        assert!(e.line_view(2).table.is_none());
        assert_eq!(cells(e, 3).unwrap(), ["a", "b"]);
        assert!(e.geometry().height(4) < LINE_H);
        // An edit in the table changes what is drawn.
        let at = e.buffer.text().find("| 1").unwrap() + 2;
        e.move_to(at, false, false);
        e.insert("one", true);
        at_end(e);
        assert_eq!(cells(e, 5).unwrap(), ["one1", ""]);
        // Breaking the delimiter row makes it text. (In Live Preview the
        // caret can't be on it; this is a raw edit.)
        let at = e.buffer.text().find(":--").unwrap();
        e.replace_raw(at..at, "x", true);
        at_end(e);
        assert!(e.line_view(3).table.is_none());
        assert_eq!(e.geometry().height(4), LINE_H);
        // Undo brings each state back.
        e.undo();
        at_end(e);
        assert_eq!(cells(e, 5).unwrap(), ["one1", ""]);
        e.undo();
        e.undo();
        e.undo();
        at_end(e);
        assert_eq!(e.buffer.text(), TABLE);
        assert_eq!(cells(e, 5).unwrap(), ["x", "y"]);
        assert!(rendered(e));
    })
    .unwrap();
}

#[gpui_kit::test]
fn incremental_tables_match_a_full_rebuild(cx: &mut TestAppContext) {
    // Two tables; typing in the paragraphs around them takes the fast
    // path, which shifts the later table instead of reading it again.
    let doc = "p\n\n| a |\n|---|\n| 1 |\n\nq\n\n|b|c|\n|-|-|\n|2|3|\n\nr\n";
    let w = editor(cx, doc);
    w.update(cx, |e, _, _| {
        let snapshot = |e: &mut Editor| {
            let end = e.buffer.len_bytes();
            e.move_to(end, false, false);
            let n = e.buffer.len_lines();
            (0..n)
                .map(|l| (e.line_view(l), e.geometry().height(l)))
                .collect::<Vec<_>>()
        };
        for (find, typed) in [
            ("q\n", "xyz"),
            ("p\n", "é😀"),
            ("r\n", "w"),
            // Line breaks and edits in or next to a table take the window
            // reparse, which keeps the models of untouched tables.
            ("q\n", "a\n\nb"),
            ("p\n", "\n\n"),
            ("| 1 |", "|"),
            ("|2|3|", "\r\n|4|5|\n"),
            ("\n\nwr", "\nx"),
            ("|b|c|", "z\n\n"),
        ] {
            // Raw edits, which may break or join table lines (typing in
            // a cell is a Cell Edit, tested in `cells.rs`).
            let at = e.buffer.text().find(find).unwrap();
            e.move_to(at, false, false);
            e.replace_raw(at..at, typed, false);
            let fast = snapshot(e);
            let tables = e.live.tables.clone();
            e.live.reset();
            assert_eq!(fast, snapshot(e), "after typing {typed:?}");
            assert_eq!(tables, e.live.tables, "after typing {typed:?}");
        }
    })
    .unwrap();
}

/// Undoing a run of typing, or edits made together, patches the block
/// index as typing does: nothing is parsed from scratch.
#[gpui_kit::test]
fn undo_and_redo_are_patched(cx: &mut TestAppContext) {
    use super::Pending;
    let w = editor(cx, "# One\n\npara\n\n| a |\n|---|\n| 1 |\n\nend\n");
    w.update(cx, |e, _, _| {
        let patched = |e: &mut Editor, what: &str| {
            assert!(matches!(e.live.pending, Pending::One(..)), "{what}");
            e.refresh_live();
        };
        e.refresh_live();
        let at = e.buffer.text().find("para").unwrap();
        e.move_to(at, false, false);
        for c in ["o", "n", "e"] {
            e.insert(c, false);
            e.refresh_live();
        }
        // The step alone: the caret's move reads the index at once.
        let done = e.buffer.undo().unwrap();
        assert_eq!(e.buffer.text().find("para"), Some(at), "one step");
        e.text_changed(done.change);
        patched(e, "undo of a run of typing");
        let done = e.buffer.redo().unwrap();
        e.text_changed(done.change);
        patched(e, "redo of it");
        let change = e.buffer.replace_all(&[(2..5, "Two"), (at..at + 3, "")]);
        e.text_changed(change.unwrap());
        patched(e, "two edits together");
    })
    .unwrap();
}

/// After any run of edits, undos, redos, reloads, cancelled edits and
/// View Mode switches, what was patched is what a newly opened Document would show.
#[gpui_kit::test]
fn patched_state_matches_a_new_document(cx: &mut TestAppContext) {
    use proptest::prelude::*;
    use proptest::test_runner::{Config, TestRunner};
    const DOC: &str = "# One\n\npara `c`\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n\
        ```rust\nfn x() {}\n```\n\nSet\n===\n\n![i](i.png)\n\n\
        ```mermaid\nflowchart TD\n  A --> B\n```\n\n- [ ] t\n  - u\n\nend\n";
    const PIECES: &[&str] = &[
        "x",
        "\n",
        "\n\n",
        "\r\n",
        "\r",
        "é",
        "|",
        "`",
        "```",
        "~~~\n",
        "# ",
        "---\n",
        "===\n",
        "![i](j.png)",
        "- ",
        "> ",
        "mermaid",
        "| c |\n|---|\n",
        "",
    ];
    let state = |e: &mut Editor| {
        let end = e.buffer.len_bytes();
        e.move_to(end, false, false);
        let lines: Vec<_> = (0..e.buffer.len_lines())
            .map(|l| (e.line_view(l), e.geometry().height(l)))
            .collect();
        let outline: Vec<_> = (e.outline().headings().iter())
            .map(|h| (h.range.clone(), h.level, h.title.clone()))
            .collect();
        (
            lines,
            outline,
            e.live.blocks.blocks().to_vec(),
            e.live.tables.clone(),
            e.live.images.iter().map(|i| i.line).collect::<Vec<_>>(),
            e.live
                .diagrams
                .iter()
                .map(|d| d.lines.clone())
                .collect::<Vec<_>>(),
        )
    };
    let op = (
        0..12u8,
        any::<prop::sample::Index>(),
        0..12usize,
        proptest::collection::vec(prop::sample::select(PIECES), 1..4),
    );
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(48);
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases,
            failure_persistence: None,
            ..Config::default()
        },
        proptest::test_runner::TestRng::deterministic_rng(Default::default()),
    );
    let w = editor(cx, "");
    let new = editor(cx, "");
    let cx = std::cell::RefCell::new(cx);
    runner
        .run(
            &(proptest::collection::vec(op, 1..12), any::<bool>()),
            |(ops, source)| {
                let cx = &mut **cx.borrow_mut();
                let open = |e: &mut Editor, text: &str, mode| {
                    e.buffer = Buffer::open(text.as_bytes()).unwrap();
                    e.live = super::LiveState::new();
                    e.view.mode = mode;
                    e.view.geometry_key = None;
                    e.outline = Default::default();
                    (e.view.caret, e.view.anchor) = (0, 0);
                };
                let mode = if source {
                    ViewMode::Source
                } else {
                    ViewMode::Live
                };
                w.update(cx, |e, _, _| open(e, DOC, mode)).unwrap();
                for (op, at, n, typed) in ops {
                    let (got, text, mode) = w
                        .update(cx, |e, _, _| {
                            let len = e.buffer.len_bytes();
                            let at = e.buffer.caret_floor(at.index(len + 1));
                            let end = e.buffer.caret_floor(at + n);
                            match op {
                                0 | 1 => e.undo(),
                                2 => e.redo(),
                                3 => {
                                    let disk = typed.concat() + &e.buffer.text();
                                    assert!(e.apply_disk(disk.as_bytes()));
                                }
                                4 => {
                                    let edits = [(at..end, typed[0]), (len..len, "z")];
                                    if end < len {
                                        assert!(e.replace_in_place(&edits));
                                    }
                                }
                                5 => {
                                    let done = e.edit_together(|e| {
                                        for t in &typed {
                                            e.replace_raw(at..at, t, false);
                                        }
                                        false
                                    });
                                    assert!(!done);
                                }
                                6 => e.toggle_view_mode(),
                                7 => {
                                    // Switched with an edit not read yet.
                                    e.replace_raw(at..end, typed[0], true);
                                    e.toggle_view_mode();
                                }
                                8 => {
                                    e.toggle_view_mode();
                                    e.refresh_live();
                                    e.replace_raw(at..end, typed[0], true);
                                    e.toggle_view_mode();
                                }
                                _ => {
                                    e.move_to(at, false, false);
                                    e.replace_raw(at..end, typed[0], true);
                                    for t in typed.iter().skip(1) {
                                        e.replace_raw(e.view.caret..e.view.caret, t, false);
                                        e.refresh_live();
                                    }
                                }
                            }
                            (state(e), e.buffer.text(), e.view.mode)
                        })
                        .unwrap();
                    let want = new
                        .update(cx, |e, _, _| {
                            open(e, &text, mode);
                            state(e)
                        })
                        .unwrap();
                    prop_assert_eq!(got, want, "after {} in {:?}", op, text);
                }
                Ok(())
            },
        )
        .unwrap();
}

/// The `[ ]` / `[x]` of the task on line `n`, as `toggle_task` takes it.
fn task_range(e: &mut Editor, n: usize) -> std::ops::Range<usize> {
    let caret = e.buffer.len_bytes();
    e.move_to(caret, false, false);
    let v = e.line_view(n);
    let start = e.buffer.line_start(n);
    let t = v.tasks.first().expect("a task checkbox");
    start + t.buf.start..start + t.buf.end
}

#[gpui_kit::test]
fn toggling_a_task_changes_one_byte_as_one_undo_step(cx: &mut TestAppContext) {
    // CRLF, a BOM, odd spacing and non-ASCII text all survive.
    let bytes = "\u{feff}- [ ]  todo é\r\n-   [X] done\r\n\r\nend  \r\n".as_bytes();
    let w = cx.add_window(move |_, cx| {
        let mut e = Editor::open(None, cx.focus_handle());
        e.buffer = Buffer::open(bytes).unwrap();
        e.live.reset();
        e
    });
    w.update(cx, |e, _, _| {
        let r = task_range(e, 0);
        let caret = e.view.caret;
        assert!(e.toggle_task(r.clone()));
        assert_eq!(e.view.caret, caret, "the caret stays put");
        assert!(e.buffer.is_dirty());
        let saved = e.buffer.save_bytes();
        let want = "\u{feff}- [x]  todo é\r\n-   [X] done\r\n\r\nend  \r\n";
        assert_eq!(saved, want.as_bytes());
        // Untouched Text: every other byte is the same.
        let diff = saved.iter().zip(bytes).filter(|(a, b)| a != b).count();
        assert_eq!((diff, saved.len()), (1, bytes.len()));
        // And back, on the upper-case one.
        let r2 = task_range(e, 1);
        assert!(e.toggle_task(r2));
        assert!(e.buffer.save_bytes().windows(3).any(|w| w == b"[ ]"));
        // Each toggle is its own undo step; undoing both restores the file.
        e.undo();
        assert_eq!(e.buffer.save_bytes(), want.as_bytes());
        e.undo();
        assert_eq!(e.buffer.save_bytes(), bytes);
        assert!(!e.buffer.is_dirty());
        // A range that no longer holds a checkbox is refused.
        assert!(!e.toggle_task(r.start + 1..r.end + 1));
        assert!(!e.toggle_task(r.start..r.end + 99));
        assert!(!e.buffer.is_dirty());
    })
    .unwrap();
    // A tab in the box is unchecked too, and the box is `[\t]` alone.
    let w = editor(cx, "-   \t[\t] tab\n\nend\n");
    w.update(cx, |e, _, _| {
        let r = task_range(e, 0);
        assert_eq!(e.buffer.slice(r.clone()).as_deref(), Some("[\t]"));
        assert!(e.toggle_task(r));
        assert_eq!(e.buffer.text(), "-   \t[x] tab\n\nend\n");
    })
    .unwrap();
}

#[gpui_kit::test]
fn links_are_found_only_in_live_preview(cx: &mut TestAppContext) {
    let w = editor(cx, "see [x](https://e.com/a) now\n");
    w.update(cx, |e, _, _| {
        assert_eq!(e.link_at(6).as_deref(), Some("https://e.com/a"));
        assert_eq!(e.link_at(1), None);
        e.toggle_view_mode();
        assert_eq!(e.link_at(6), None);
    })
    .unwrap();
}

#[test]
fn link_targets() {
    use super::links::{link_target, LinkTarget};
    use std::path::Path;
    let doc = Path::new("/notes/a.md");
    let web = |s: &str| LinkTarget::Web(s.into());
    assert_eq!(
        link_target("https://e.com", Some(doc)),
        web("https://e.com")
    );
    assert_eq!(link_target(" HTTP://e.com ", None), web("HTTP://e.com"));
    assert_eq!(
        link_target("sub/my%20b.md#top", Some(doc)),
        LinkTarget::File("/notes/sub/my b.md".into())
    );
    assert_eq!(
        link_target("../c.MARKDOWN?x", Some(doc)),
        LinkTarget::File("/notes/../c.MARKDOWN".into())
    );
    for ext in ["markdown", "mdown", "mkd"] {
        assert_eq!(
            link_target(&format!("d.{ext}"), Some(doc)),
            LinkTarget::File(format!("/notes/d.{ext}").into())
        );
    }
    for bad in [
        "mailto:a@b.c",
        "file:///etc/x.md",
        "javascript:x",
        "/abs.md",
        "img.png",
        "x.mdx",
        "dir.md/",
        "dir.md/.",
        "dir.md/#top",
        "#h",
        "http:x.md",
        "C:x.md",
        "C:\\x.md",
    ] {
        assert!(
            matches!(link_target(bad, Some(doc)), LinkTarget::Unsupported(_)),
            "{bad}"
        );
    }
    // An unsaved Document has no folder to resolve against.
    assert!(matches!(
        link_target("b.md", None),
        LinkTarget::Unsupported(_)
    ));
    // Bad escapes are kept as written.
    assert_eq!(
        link_target("%zz%e9.md", Some(doc)),
        LinkTarget::File("/notes/%zz%e9.md".into())
    );
}

#[gpui_kit::test]
fn reading_mode_reveals_no_syntax(cx: &mut TestAppContext) {
    let doc = "# Title\n\nsome **bold** text\n\n| a | **b** |\n|---|---|\n| 1 | 2 |\n";
    let w = editor(cx, doc);
    w.update(cx, |e, _, _| {
        // The caret in the bold text and on the heading's line: Live
        // Preview reveals their syntax there.
        e.move_to(doc.find("old").unwrap(), false, false);
        assert_eq!(e.line_view(2).display, "some **bold** text");
        let away = e.line_view(0);
        e.move_to(2, false, false);
        let near = e.line_view(0);
        assert_ne!(away, near);
        e.toggle_reading_mode();
        assert_eq!(e.view.mode, ViewMode::Reading);
        e.move_to(2, false, false);
        assert_eq!(
            e.line_view(0),
            away,
            "the heading as if the caret were away"
        );
        e.move_to(doc.find("old").unwrap(), false, false);
        assert_eq!(e.line_view(2).display, "some bold text");
        // A selection across the table leaves it a grid, its cells'
        // syntax hidden.
        e.move_to(0, false, false);
        e.move_to(doc.len(), true, false);
        let v = e.line_view(4);
        assert!(v.table.is_some());
        assert_eq!(v.display, "| a | b |");
        // Back to Live Preview; Source Mode's toggle leaves either.
        e.toggle_reading_mode();
        assert_eq!(e.view.mode, ViewMode::Live);
        e.toggle_reading_mode();
        e.toggle_view_mode();
        assert_eq!(e.view.mode, ViewMode::Source);
        e.toggle_reading_mode();
        assert_eq!(e.view.mode, ViewMode::Reading);
    })
    .unwrap();
}

#[gpui_kit::test]
fn reading_mode_refuses_edits_but_copies(cx: &mut TestAppContext) {
    use markaround_syntax::commands::Command;
    cx.update(crate::bind_editor_keys);
    let doc = "one two\n\n- [ ] task\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    let w = editor(cx, doc);
    w.update(cx, |e, _, _| {
        e.move_to(3, false, false);
        e.insert("!", true);
        e.toggle_reading_mode();
        assert!(
            e.a11y_snapshot().read_only,
            "AccessKit sees a read-only text"
        );
        e.move_to(0, false, false);
        e.move_to(3, true, false);
        e.insert("x", true);
        e.delete(false);
        e.run_command(Command::Bold);
        assert!(!e.insert_table(2, 2));
        assert_eq!(
            e.paste_text("a\tb\n1\t2\n", false),
            crate::structure::Outcome::Refused
        );
        let task = doc.find("[ ]").unwrap() + 1;
        assert!(!e.toggle_task(task..task + 3));
        e.move_to(doc.find('1').unwrap() + 1, false, false);
        assert_eq!(
            e.table_command(crate::structure::TableCommand::InsertRowBelow),
            crate::structure::Outcome::Refused
        );
        // Undo and Redo still work (ADR-0004: an Agent Edit may land
        // in Reading Mode), and nothing above was recorded.
        e.undo();
        assert_eq!(e.buffer.text(), doc);
        e.redo();
        assert_eq!(
            e.buffer.text(),
            "one! two\n\n- [ ] task\n\n| a | b |\n|---|---|\n| 1 | 2 |\n"
        );
        e.move_to(0, false, false);
        e.move_to(4, true, false);
    })
    .unwrap();
    let mut vcx = gpui_kit::VisualTestContext::from_window(w.into(), cx);
    w.update(&mut vcx, |e, window, cx| window.focus(&e.view.focus, cx))
        .unwrap();
    let m = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    vcx.simulate_keystrokes(&format!("{m}-c"));
    assert_eq!(
        vcx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
        Some("one!")
    );
    // Cut copies nothing and removes nothing; typing goes nowhere.
    vcx.simulate_keystrokes(&format!("{m}-x backspace enter"));
    vcx.simulate_input("typed");
    w.update(&mut vcx, |e, _, _| {
        assert!(e.buffer.text().starts_with("one! two\n"));
        e.toggle_reading_mode();
        e.undo();
        assert_eq!(e.buffer.text(), doc, "the history survives Reading Mode");
    })
    .unwrap();
}

#[gpui_kit::test]
fn focus_mode_lights_the_block_at_the_caret(cx: &mut TestAppContext) {
    let doc = "# Title\n\nfirst line\nsecond line\n\n- a\n- b\n";
    let w = editor(cx, doc);
    w.update(cx, |e, _, _| {
        assert_eq!(e.focus_lines(), None, "off by default");
        e.toggle_focus_mode();
        e.move_to(doc.find("second").unwrap(), false, false);
        assert_eq!(e.focus_lines(), Some(2..4), "the whole paragraph");
        e.move_to(doc.find("- b").unwrap(), false, false);
        assert_eq!(e.focus_lines(), Some(5..7));
        // Between blocks, the caret's line alone.
        e.move_to(doc.find("\n\n- a").unwrap() + 1, false, false);
        assert_eq!(e.focus_lines(), Some(4..5));
        // Source Mode lights the lines around the caret too.
        e.toggle_view_mode();
        e.move_to(doc.find("first").unwrap(), false, false);
        assert_eq!(e.focus_lines(), Some(2..4));
        e.toggle_focus_mode();
        assert_eq!(e.focus_lines(), None);
    })
    .unwrap();
}

#[gpui_kit::test]
fn focus_lines_are_found_again_only_when_needed(cx: &mut TestAppContext) {
    let doc = "first\n\nsecond\nmore\n";
    let w = editor(cx, doc);
    w.update(cx, |e, _, _| {
        e.toggle_focus_mode();
        e.move_to(doc.find("second").unwrap(), false, false);
        assert_eq!(e.focus_lines(), Some(2..4));
        // A frame with nothing changed reads the cache.
        let (key, _) = e.view.focus_cache.clone().unwrap();
        e.view.focus_cache = Some((key, Some(0..1)));
        assert_eq!(e.focus_lines(), Some(0..1));
        // An edit, a caret move or a View Mode change finds them again.
        e.insert("x\n\n", true);
        assert_eq!(e.focus_lines(), Some(4..6));
        e.move_to(0, false, false);
        assert_eq!(e.focus_lines(), Some(0..1));
        e.view.focus_cache = Some((e.view.focus_cache.clone().unwrap().0, Some(3..4)));
        e.toggle_reading_mode();
        assert_eq!(e.focus_lines(), Some(0..1));
    })
    .unwrap();
}

/// Split panes: a Source Mode view beside a Live Preview one of the
/// same Document parses nothing of its own, and draws with uniform
/// lines from the index the other keeps current.
#[gpui_kit::test]
fn a_source_view_beside_a_live_one_shares_the_index(cx: &mut TestAppContext) {
    let doc = "# T\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    let w = editor(cx, doc);
    w.update(cx, |e, window, cx| {
        assert_consistent(e);
        let live = e.view_id();
        let source = e.add_view(window, cx);
        e.with_view(source, |e| e.set_view_mode(ViewMode::Source));
        assert!(matches!(e.live.pending, super::Pending::Clean));
        assert!(e.live.fresh, "nothing to parse again");
        // The Source Mode view is focused, and edits.
        assert!(e.make_resident(source));
        e.move_to(e.buffer.len_bytes(), false, false);
        e.insert("x", true);
        assert_eq!(e.geometry().height(0), LINE_H, "uniform in Source Mode");
        assert!(e.block_images().is_empty());
        assert!(matches!(e.live.pending, super::Pending::Clean));
        assert_eq!(e.live.tables.len(), 1, "kept for the Live Preview view");
        e.with_view(live, |e| {
            assert!(e.geometry().height(0) > LINE_H);
            assert!(matches!(e.live.pending, super::Pending::Clean));
            assert_consistent(e);
        });
        // The Live Preview view closes: only the index is kept.
        assert!(e.remove_view(live));
        e.geometry();
        assert!(e.live.tables.is_empty());
        assert!(matches!(e.live.pending, super::Pending::Clean));
        assert_eq!(e.live.blocks.blocks().len(), 2);
    })
    .unwrap();
}

/// Two views that draw a table differently (one selects across it, so
/// it shows raw) each keep their own geometry rather than rebuilding
/// the other's on every frame; an edit in either renews both.
#[gpui_kit::test]
fn each_view_keeps_its_own_geometry(cx: &mut TestAppContext) {
    let doc = "# T\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\ntext\n";
    let w = editor(cx, doc);
    w.update(cx, |e, window, cx| {
        let other = e.add_view(window, cx);
        e.move_to(0, false, false);
        e.move_to(e.buffer.len_bytes(), true, false);
        let geometry = |e: &mut Editor| {
            let mine = e.geometry_rc();
            let theirs = e.with_view(other, |e| e.geometry_rc()).unwrap();
            (mine, theirs)
        };
        let (a1, b1) = geometry(e);
        let (a2, b2) = geometry(e);
        assert!(std::rc::Rc::ptr_eq(&a1, &a2) && std::rc::Rc::ptr_eq(&b1, &b2));
        assert!(!std::rc::Rc::ptr_eq(&a1, &b1));
        assert_eq!(
            b1.height(3),
            super::geometry::TABLE_RULE_H,
            "a grid in the other view"
        );
        assert_eq!(a1.height(3), LINE_H, "raw text in this one");
        e.move_to(e.buffer.len_bytes(), false, false);
        e.insert("# H\n", true);
        let (a3, b3) = geometry(e);
        assert!(
            !std::rc::Rc::ptr_eq(&b2, &b3),
            "the parked view's is renewed"
        );
        assert!(b3.height(e.buffer.len_lines() - 2) > LINE_H);
        assert!(a3.height(e.buffer.len_lines() - 2) > LINE_H);
    })
    .unwrap();
}

/// A view that is not focused follows the edits made in the other: its
/// caret and selection move with the text, through undo too.
#[gpui_kit::test]
fn a_parked_view_follows_edits_and_undo(cx: &mut TestAppContext) {
    let w = editor(cx, "one two\nthree\n");
    w.update(cx, |e, window, cx| {
        let other = e.add_view(window, cx);
        e.with_view(other, |e| {
            e.move_to(4, false, false);
            e.move_to(7, true, false);
        });
        e.move_to(0, false, false);
        e.insert("zero ", true);
        let sel = e.with_view(other, |e| (e.view.anchor, e.view.caret, e.selected_text()));
        assert_eq!(sel, Some((9, 12, "two".to_string())));
        assert_eq!(e.view.caret, 5, "the resident view's own caret");
        e.undo();
        let sel = e.with_view(other, |e| (e.view.anchor, e.view.caret));
        assert_eq!(sel, Some((4, 7)));
        // One Document: one undo history, one Dirty state.
        assert!(!e.buffer.is_dirty());
        assert_eq!(e.view_count(), 2);
    })
    .unwrap();
}

/// A parked view whose changes since are no longer known (more than
/// the Buffer's change log holds) keeps only a caret near where it was,
/// not a selection of text the user never chose.
#[gpui_kit::test]
fn a_parked_view_too_far_behind_loses_its_selection(cx: &mut TestAppContext) {
    let w = editor(cx, "one two\nthree\n");
    w.update(cx, |e, window, cx| {
        let other = e.add_view(window, cx);
        e.with_view(other, |e| {
            e.move_to(4, false, false);
            e.move_to(7, true, false);
        });
        e.move_to(0, false, false);
        for _ in 0..1000 {
            e.insert("x", true);
        }
        let sel = e.with_view(other, |e| (e.view.anchor, e.view.caret));
        assert_eq!(sel, Some((7, 7)));
    })
    .unwrap();
}

/// A parked view's caret that the other view's edit leaves on a grid
/// table's delimiter row settles into a cell when the view comes back,
/// so typing there edits a cell rather than breaking the table.
#[gpui_kit::test]
fn a_parked_caret_moved_onto_a_delimiter_row_settles_in_a_cell(cx: &mut TestAppContext) {
    let doc = "| a | b |\n|---|---|\n| 1 | 2 |\n\npara\n";
    let w = editor(cx, doc);
    w.update(cx, |e, window, cx| {
        let other = e.add_view(window, cx);
        let in_body = doc.find("| 1").unwrap() + 2;
        e.with_view(other, |e| e.move_to(in_body, false, false));
        // The other view, in Source Mode, rewrites the delimiter and
        // body rows as just a delimiter row: the parked caret maps to
        // the rewrite's start.
        e.set_view_mode(ViewMode::Source);
        let delim = doc.find("|---").unwrap();
        let end = doc.find("\n\npara").unwrap() + 1;
        e.move_to(delim, false, false);
        e.move_to(end, true, false);
        e.insert("|---|---|\n", true);
        assert_eq!(e.buffer.text(), "| a | b |\n|---|---|\n\npara\n");
        let caret = e.with_view(other, |e| {
            (e.view.caret, e.cell_cursor().map(|c| (c.row, c.col)))
        });
        assert_eq!(caret, Some((3, Some((0, 0)))), "in the header's first cell");
    })
    .unwrap();
}

#[gpui_kit::test]
fn reading_mode_and_back_parse_nothing_again(cx: &mut TestAppContext) {
    let doc = "# T\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    let w = editor(cx, doc);
    w.update(cx, |e, _, _| {
        assert_consistent(e);
        assert!(matches!(e.live.pending, super::Pending::Clean));
        for _ in 0..2 {
            e.toggle_reading_mode();
            assert!(matches!(e.live.pending, super::Pending::Clean));
            assert!(e.live.fresh, "kept as it was");
            assert_eq!(e.live.tables.len(), 1);
            assert_consistent(e);
        }
        // Through Source Mode, which keeps only the index, with an edit
        // there: its tables are read again, and nothing parsed.
        e.toggle_view_mode();
        e.block_index();
        assert!(e.live.tables.is_empty());
        e.move_to(3, false, false);
        e.insert("x", false);
        assert!(matches!(e.live.pending, super::Pending::One(..)));
        e.toggle_view_mode();
        assert!(matches!(e.live.pending, super::Pending::One(..)));
        assert_consistent(e);
        assert_eq!(e.live.tables.len(), 1);
        e.toggle_view_mode();
        e.block_index();
        e.toggle_view_mode();
        assert!(matches!(e.live.pending, super::Pending::Clean));
        assert_consistent(e);
        assert_eq!(e.live.tables.len(), 1);
    })
    .unwrap();
}

/// Neon: when a Document's last `$$` went, where its math had been was kept
/// as it was and no longer moved; once `$$` came back, the same math was
/// there twice.
#[gpui_kit::test]
fn math_that_goes_and_comes_back_is_there_once(cx: &mut TestAppContext) {
    let w = editor(cx, "hello\n\nr1\n$$x$$\nr3\n");
    w.update(cx, |e, _, _| {
        let lines =
            |e: &mut Editor| -> Vec<_> { e.maths().iter().map(|m| m.lines.clone()).collect() };
        let there = lines(e);
        assert_eq!(there.len(), 1);
        let edit = |e: &mut Editor, at: usize, gone: usize, with: &str| {
            assert!(e.replace_range(at..at + gone, with, true));
            lines(e)
        };
        // `$a$x$b$`: no `$$` left.
        assert!(edit(e, 11, 0, "a").is_empty());
        assert!(edit(e, 15, 0, "b").is_empty());
        assert_eq!(e.buffer.text(), "hello\n\nr1\n$a$x$b$\nr3\n");
        assert!(edit(e, 3, 0, "1234567890").is_empty());
        edit(e, 25, 1, "");
        assert_eq!(edit(e, 21, 1, ""), there);
        assert_eq!(edit(e, 8, 0, "z"), there);
    })
    .unwrap();
}

/// A reference link is drawn and followed as an inline one, wherever it is
/// defined, and follows its definition as that is edited.
#[gpui_kit::test]
fn reference_links_follow_their_definition(cx: &mut TestAppContext) {
    let doc =
        "See [the guide][g] and [G][].\n\n> [g]\n\n![pic][p]\n\nend\n\n[g]: one.md\n[p]: a.png\n";
    let w = editor(cx, doc);
    w.update(cx, |e, _, _| {
        e.move_to(doc.find("end").unwrap(), false, false);
        assert_eq!(e.line_view(0).display, "See the guide and G.");
        let quoted = doc.find("> [g]").unwrap() + 3;
        assert_eq!(e.link_at(6).as_deref(), Some("one.md"));
        assert_eq!(e.link_at(quoted).as_deref(), Some("one.md"));
        let image = e.block_image_at(4).expect("a block image");
        assert_eq!((image.dest.as_str(), image.alt.as_str()), ("a.png", "pic"));

        // Typing in a paragraph keeps what is known; the definition's own
        // edits, and its going and coming back, are followed.
        assert!(e.replace_range(0..3, "Look at", true));
        assert_eq!(e.link_at(12).as_deref(), Some("one.md"));
        let at = |e: &Editor, s: &str| e.buffer.text().find(s).unwrap();
        let one = at(e, "one.md");
        assert!(e.replace_range(one..one + 3, "two", true));
        assert_eq!(e.link_at(12).as_deref(), Some("two.md"));
        let def = at(e, "[g]: two");
        assert!(e.replace_range(def..def + 1, "", true));
        assert_eq!(e.link_at(12), None);
        assert!(e.line_view(0).display.contains("[the guide][g]"));
        assert!(e.replace_range(def..def, "[", true));
        assert_eq!(e.link_at(12).as_deref(), Some("two.md"));
        // The first of two counts.
        assert!(e.replace_range(0..0, "[g]: zero.md\n\n", true));
        let link = at(e, "the guide");
        assert_eq!(e.link_at(link).as_deref(), Some("zero.md"));
        // In Source Mode the text is as it is.
        e.set_view_mode(ViewMode::Source);
        assert!(e.line_view(2).display.contains("[the guide][g]"));
    })
    .unwrap();
}

/// Neon: the definitions were all read again on most edits. What is kept of
/// them across edits is what reading everything finds.
#[gpui_kit::test]
fn link_definitions_kept_across_edits_are_the_documents(cx: &mut TestAppContext) {
    let doc = "[a]: 1\n\n- [b]: 2\n- x\n\ntext [a] [b]\n\n> [c]: 3\n>\n> [a]: 4\n\n\
        ```\n[d]: 5\n```\n\n[^n]: note\n\n    [e]: 6\n\n[f]: 7\nend\n";
    let w = editor(cx, doc);
    w.update(cx, |e, _, _| {
        let pieces = [
            "", "x", "\n", "\n\n", "]:", "[a]: 8\n", "> ", "- ", "    ", "```\n", "é", "]", ":",
        ];
        // Any edits will do, the same each time.
        let mut seed = 1u32;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as usize % n
        };
        for i in 0..3000 {
            if i % 40 == 39 {
                while e.buffer.undo().is_some() {}
                e.live.reset();
            }
            let text = e.buffer.text();
            let snap = |at: usize| (0..=at).rev().find(|&i| text.is_char_boundary(i)).unwrap();
            let start = snap(next(text.len() + 1));
            let end = snap((start + next(4)).min(text.len())).max(start);
            e.replace_range(start..end, pieces[next(pieces.len())], true);
            let kept = e.link_defs();
            let text = e.buffer.text();
            let fresh = markaround_syntax::references::LinkDefs::find(
                markaround_syntax::BlockIndex::parse(&text).blocks(),
                text.len(),
                text.match_indices("]:").map(|(at, _)| at),
                |r| text.get(r).map(str::to_owned),
                &mut vec![],
            );
            assert_eq!(*kept, fresh, "{text:?}");
        }
    })
    .unwrap();
}
