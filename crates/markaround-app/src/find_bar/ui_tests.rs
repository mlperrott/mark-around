//! The Find Bar in a window: keys, the count, Replace and Replace All,
//! Reading Mode and read-only Documents, tables, Live Preview, and edits
//! made while it is open.

use super::{FindBar, MAX_MATCHES};
use crate::live::ViewMode;
use crate::workspace::Workspace;
use crate::Editor;
use gpui_kit::{Entity, Focusable as _, TestAppContext, VisualTestContext};
use std::path::PathBuf;

const M: &str = if cfg!(target_os = "macos") {
    "cmd"
} else {
    "ctrl"
};

/// Replace's key: Cmd+Alt+F on macOS, Ctrl+H elsewhere.
const REPLACE: &str = if cfg!(target_os = "macos") {
    "cmd-alt-f"
} else {
    "ctrl-h"
};

/// Match Case's key in the bar: Cmd+Alt+C on macOS, Alt+C elsewhere.
const CASE: &str = if cfg!(target_os = "macos") {
    "cmd-alt-c"
} else {
    "alt-c"
};

struct Win {
    ws: Entity<Workspace>,
    cx: VisualTestContext,
    _dir: tempfile::TempDir,
}

/// A window on one file holding `bytes`, with every binding.
fn window(cx: &mut TestAppContext, bytes: &[u8]) -> Win {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("doc.md");
    std::fs::write(&path, bytes).unwrap();
    window_on(cx, vec![path], dir)
}

fn window_on(cx: &mut TestAppContext, paths: Vec<PathBuf>, dir: tempfile::TempDir) -> Win {
    window_with(cx, None, paths, dir)
}

/// A window on one file holding `bytes`, in its Folder, so the window
/// stays open with no tab.
fn window_in_folder(cx: &mut TestAppContext, bytes: &[u8]) -> Win {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("doc.md");
    std::fs::write(&path, bytes).unwrap();
    window_with(cx, Some(dir.path().to_path_buf()), vec![path], dir)
}

fn window_with(
    cx: &mut TestAppContext,
    folder: Option<PathBuf>,
    paths: Vec<PathBuf>,
    dir: tempfile::TempDir,
) -> Win {
    crate::ribbon::init_for_tests(cx);
    cx.update(crate::bind_all_keys);
    let (ws, mut vcx) = crate::test_support::open_workspace(cx, folder, paths);
    let e = ws.read_with(&vcx, |ws, _| ws.active_editor().cloned().unwrap());
    let f = e.read_with(&vcx, |e, _| e.view.focus.clone());
    vcx.update(|window, cx| window.focus(&f, cx));
    vcx.run_until_parked();
    Win {
        ws,
        cx: vcx,
        _dir: dir,
    }
}

impl Win {
    fn editor(&mut self) -> Entity<Editor> {
        self.ws
            .read_with(&self.cx, |ws, _| ws.active_editor().cloned())
            .unwrap()
    }

    fn bar(&mut self) -> Entity<FindBar> {
        self.ws
            .read_with(&self.cx, |ws, _| ws.find_bar().cloned())
            .expect("the bar was opened")
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.settle();
    }

    fn typed(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.settle();
    }

    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.cx.executor().advance_clock(super::DEBOUNCE);
        self.cx.run_until_parked();
    }

    fn count(&mut self) -> String {
        let bar = self.bar();
        bar.update(&mut self.cx, |b, cx| b.count_for_tests(cx))
    }

    fn text(&mut self) -> String {
        let e = self.editor();
        e.read_with(&self.cx, |e, _| e.buffer.text())
    }

    fn bytes(&mut self) -> Vec<u8> {
        let e = self.editor();
        e.read_with(&self.cx, |e, _| e.buffer.save_bytes())
    }

    fn selected(&mut self) -> (usize, usize) {
        let e = self.editor();
        e.read_with(&self.cx, |e, _| (e.sel().start, e.sel().end))
    }

    fn editor_focused(&mut self) -> bool {
        let e = self.editor();
        self.cx
            .update(|window, cx| e.read(cx).view.focus.is_focused(window))
    }

    fn query_focused(&mut self) -> bool {
        let (q, _) = self.bar().read_with(&self.cx, |b, _| b.fields_for_tests());
        self.cx
            .update(|window, cx| q.read(cx).focus_handle(cx).is_focused(window))
    }

    fn set_replacement(&mut self, text: &str) {
        let (_, r) = self.bar().read_with(&self.cx, |b, _| b.fields_for_tests());
        self.cx
            .update(|window, cx| r.update(cx, |r, cx| r.set_value(text.to_string(), window, cx)));
    }

    /// The matches highlighted in the active view, with the current one.
    fn highlights(&mut self) -> Vec<(String, bool)> {
        let e = self.editor();
        e.update(&mut self.cx, |e, _| {
            let text = e.buffer.text();
            e.find_highlights(0..usize::MAX)
                .into_iter()
                .map(|(r, current)| (text.get(r).unwrap_or("?").to_string(), current))
                .collect()
        })
    }

    fn edit(&mut self, f: impl FnOnce(&mut Editor)) {
        let e = self.editor();
        e.update(&mut self.cx, |e, cx| {
            f(e);
            cx.notify();
        });
        self.settle();
    }
}

/// Open, type, walk the matches both ways round, and count them.
#[gpui_kit::test]
fn find_walks_the_matches_and_counts_them(cx: &mut TestAppContext) {
    let mut w = window(cx, b"cat dog cat\nbird cat\n");
    w.keys(&format!("{M}-f"));
    assert!(w.query_focused(), "Find takes the keyboard");
    w.typed("cat");
    assert_eq!(w.selected(), (0, 3), "the nearest match is selected");
    assert_eq!(w.count(), "1 of 3");
    w.keys("enter");
    assert_eq!((w.selected(), w.count().as_str()), ((8, 11), "2 of 3"));
    w.keys("enter");
    assert_eq!(w.selected(), (17, 20));
    w.keys("enter");
    assert_eq!(
        (w.selected(), w.count().as_str()),
        ((0, 3), "1 of 3"),
        "wraps"
    );
    w.keys("shift-enter");
    assert_eq!(w.selected(), (17, 20), "wraps back");
    // Cmd/Ctrl+G and Shift with it work from the field too.
    w.keys(&format!("{M}-g"));
    assert_eq!(w.selected(), (0, 3));
    w.keys(&format!("{M}-shift-g"));
    assert_eq!(w.selected(), (17, 20));
    assert!(w.query_focused());
    assert_eq!(
        w.highlights(),
        [
            ("cat".into(), false),
            ("cat".into(), false),
            ("cat".into(), true)
        ]
    );
    w.typed("x");
    assert_eq!(w.count(), "No results");
    assert!(w.highlights().is_empty());
}

/// Escape gives the keyboard back to the Document with the match selected,
/// and its highlights go; Cmd/Ctrl+G from the Document walks on.
#[gpui_kit::test]
fn escape_returns_to_the_document_with_the_match_selected(cx: &mut TestAppContext) {
    let mut w = window(cx, b"one two one two\n");
    w.keys(&format!("{M}-f"));
    w.typed("two");
    w.keys("enter");
    assert_eq!(w.selected(), (12, 15));
    w.keys("escape");
    assert!(w.editor_focused());
    assert_eq!(w.selected(), (12, 15));
    assert!(!w.bar().read_with(&w.cx, |b, _| b.is_open()));
    assert!(w.highlights().is_empty(), "no matches shown once closed");
    // From the Document, the last query is walked again.
    w.keys(&format!("{M}-g"));
    assert_eq!(w.selected(), (4, 7));
    assert!(w.editor_focused(), "the keyboard stays in the Document");
}

/// Find is seeded with the selection when it is on one line.
#[gpui_kit::test]
fn find_is_seeded_with_a_one_line_selection(cx: &mut TestAppContext) {
    let mut w = window(cx, b"alpha beta\ngamma beta\n");
    w.edit(|e| e.select_range(6..10));
    w.keys(&format!("{M}-f"));
    let q = w.bar().read_with(&w.cx, |b, cx| b.query_for_tests(cx));
    assert_eq!(q, "beta");
    assert_eq!(w.count(), "1 of 2");
    // Across lines it is not.
    w.keys("escape");
    w.edit(|e| e.select_range(0..15));
    w.keys(&format!("{M}-f"));
    let q = w.bar().read_with(&w.cx, |b, cx| b.query_for_tests(cx));
    assert_eq!(q, "beta");
}

/// The toggles' keys in the bar, and an invalid regular expression shown,
/// not panicking.
#[gpui_kit::test]
fn toggles_and_an_invalid_regular_expression(cx: &mut TestAppContext) {
    let mut w = window(cx, b"Cat cat CAT\n");
    w.keys(&format!("{M}-f"));
    w.typed("cat");
    assert_eq!(w.count(), "1 of 3");
    w.keys(CASE);
    assert!(w
        .bar()
        .read_with(&w.cx, |b, _| b.options_for_tests().match_case));
    assert_eq!(w.count(), "1 of 1");
    assert_eq!(w.selected(), (4, 7));
    w.keys(CASE);
    let regex = if cfg!(target_os = "macos") {
        "cmd-alt-r"
    } else {
        "alt-r"
    };
    w.keys(regex);
    w.typed("(");
    assert_eq!(w.count(), "Invalid regular expression");
    assert!(w.highlights().is_empty());
    w.keys("backspace");
    assert_eq!(w.count(), "2 of 3", "the match selected stays current");
    let word = if cfg!(target_os = "macos") {
        "cmd-alt-w"
    } else {
        "alt-w"
    };
    w.keys(word);
    assert!(w
        .bar()
        .read_with(&w.cx, |b, _| b.options_for_tests().whole_word));
}

/// An empty query finds nothing and shows no count.
#[gpui_kit::test]
fn an_empty_query_finds_nothing(cx: &mut TestAppContext) {
    let mut w = window(cx, b"text\n");
    w.keys(&format!("{M}-f"));
    assert_eq!(w.count(), "");
    assert!(w.highlights().is_empty());
    w.keys("enter");
    assert_eq!(w.selected(), (0, 0), "nothing to go to");
    w.typed("t");
    assert_eq!(w.count(), "1 of 2");
    w.keys("backspace");
    assert_eq!(w.count(), "");
    assert!(w.highlights().is_empty());
}

/// Replace replaces the current match and goes to the next; Replace All
/// replaces every one. Each is one undo step, and every other byte of a
/// BOM and CRLF file stays as it was.
#[gpui_kit::test]
fn replace_and_replace_all_are_one_undo_step_each(cx: &mut TestAppContext) {
    let doc = "\u{feff}cat one\r\n\r\ncat two  \r\ncat\r\n";
    let mut w = window(cx, doc.as_bytes());
    w.keys(REPLACE);
    assert!(w
        .bar()
        .update(&mut w.cx, |b, cx| b.replace_row_for_tests(cx)));
    w.typed("cat");
    w.set_replacement("dog");
    assert_eq!(w.selected(), (0, 3));
    w.bar().update(&mut w.cx, |b, cx| b.replace(cx));
    w.settle();
    assert_eq!(
        w.bytes(),
        "\u{feff}dog one\r\n\r\ncat two  \r\ncat\r\n".as_bytes()
    );
    assert_eq!(w.selected(), (11, 14), "the next match is selected");
    assert_eq!(w.count(), "1 of 2");
    let e = w.editor();
    assert!(e.read_with(&w.cx, |e, _| e.buffer.is_dirty()));
    w.edit(|e| e.undo());
    assert_eq!(w.bytes(), doc.as_bytes(), "one undo step");
    assert!(!e.read_with(&w.cx, |e, _| e.buffer.is_dirty()));
    // Replace All, after a typed edit, which stays its own step.
    w.edit(|e| {
        e.move_to(e.buffer.len_bytes(), false, false);
        e.insert("x", false);
    });
    w.bar().update(&mut w.cx, |b, cx| b.replace_all(cx));
    w.settle();
    assert_eq!(
        w.bytes(),
        "\u{feff}dog one\r\n\r\ndog two  \r\ndog\r\nx".as_bytes()
    );
    assert_eq!(w.count(), "No results · Replaced 3");
    w.edit(|e| e.undo());
    assert_eq!(w.bytes(), format!("{doc}x").as_bytes(), "one undo step");
    w.edit(|e| e.redo());
    assert_eq!(w.text(), "dog one\r\n\r\ndog two  \r\ndog\r\nx");
}

/// Regex mode expands groups in the replacement; plain text does not.
#[gpui_kit::test]
fn regex_replacements_expand_groups(cx: &mut TestAppContext) {
    let mut w = window(cx, b"2024-12-13 and 1999-01-02\n");
    w.keys(REPLACE);
    let regex = if cfg!(target_os = "macos") {
        "cmd-alt-r"
    } else {
        "alt-r"
    };
    w.keys(regex);
    w.typed(r"(\d+)-(?P<m>\d+)-(\d+)");
    w.set_replacement("$3/${m}/$1 $$");
    w.bar().update(&mut w.cx, |b, cx| b.replace_all(cx));
    w.settle();
    assert_eq!(w.text(), "13/12/2024 $ and 02/01/1999 $\n");
}

/// Reading Mode is find-only, and a read-only Document refuses Replace
/// with its read-only message.
#[gpui_kit::test]
fn replace_is_refused_in_reading_mode_and_read_only(cx: &mut TestAppContext) {
    let mut w = window(cx, b"cat cat\n");
    w.edit(|e| e.set_view_mode(ViewMode::Reading));
    w.keys(REPLACE);
    w.typed("cat");
    assert_eq!(w.count(), "1 of 2", "Find works");
    assert!(
        !w.bar()
            .update(&mut w.cx, |b, cx| b.replace_row_for_tests(cx)),
        "no replace row"
    );
    w.set_replacement("dog");
    w.bar().update(&mut w.cx, |b, cx| {
        b.replace(cx);
        b.replace_all(cx);
    });
    w.settle();
    assert_eq!(w.text(), "cat cat\n");
    // The Editor refuses too, should anything ask it.
    let e = w.editor();
    let view = e.read_with(&w.cx, |e, _| e.view_id());
    let q = markaround_search::fulltext::Query::new("cat").unwrap();
    let r = e.update(&mut w.cx, |e, _| e.find_replace_all(view, &q, "dog"));
    assert_eq!(r, Err("Reading Mode is find-only.".to_string()));

    w.edit(|e| {
        e.set_view_mode(ViewMode::Source);
        e.read_only = Some("Not UTF-8 text: opened read-only.".into());
    });
    assert!(w
        .bar()
        .update(&mut w.cx, |b, cx| b.replace_row_for_tests(cx)));
    w.bar().update(&mut w.cx, |b, cx| b.replace_all(cx));
    w.settle();
    assert_eq!(w.text(), "cat cat\n");
    assert_eq!(w.count(), "1 of 2 · Not UTF-8 text: opened read-only.");
    w.bar().update(&mut w.cx, |b, cx| b.replace(cx));
    assert_eq!(w.text(), "cat cat\n");
}

/// A match in a table cell is replaced through a Cell Edit (a `|` in the
/// new text escaped); one across cells is skipped and counted.
#[gpui_kit::test]
fn table_matches_are_cell_edits_and_cross_cell_ones_are_skipped(cx: &mut TestAppContext) {
    let doc = "Intro ab\n\n| ab | cd |\n|----|----|\n| xab | ab cd |\n";
    let mut w = window(cx, doc.as_bytes());
    w.keys(REPLACE);
    let regex = if cfg!(target_os = "macos") {
        "cmd-alt-r"
    } else {
        "alt-r"
    };
    w.keys(regex);
    w.typed(r"ab \| cd|ab");
    w.set_replacement("a|b");
    w.bar().update(&mut w.cx, |b, cx| b.replace_all(cx));
    w.settle();
    // The header's `ab | cd` crosses its cells: the alternation's first
    // branch takes it, and it is skipped.
    assert_eq!(
        w.text(),
        "Intro a|b\n\n| ab | cd |\n|----|----|\n| xa\\|b | a\\|b cd |\n"
    );
    assert!(
        w.count().ends_with("Replaced 3, 1 skipped in tables"),
        "{}",
        w.count()
    );
    // The table is still one table of two columns.
    let t = markaround_table::Table::parse(w.text().get("Intro a|b\n\n".len()..).unwrap()).unwrap();
    assert_eq!((t.rows(), t.cols()), (2, 2));
    // One Replace in a cell, from Source Mode too; one across cells is
    // skipped, going on to the next.
    w.edit(|e| {
        e.undo();
        e.set_view_mode(ViewMode::Source);
    });
    assert_eq!(w.text(), doc);
    let e = w.editor();
    let view = e.read_with(&w.cx, |e, _| e.view_id());
    let header = doc.find("| ab").unwrap() + 2;
    let across = markaround_search::fulltext::Query::with_options(
        r"ab \| cd",
        markaround_search::fulltext::QueryOptions {
            regex: true,
            ..Default::default()
        },
    )
    .unwrap()
    .unwrap();
    let r = e.update(&mut w.cx, |e, _| {
        e.select_range(header..header + 7);
        e.find_replace(view, &across, "X")
    });
    assert_eq!(r, Ok(crate::find::Replaced::Done { skipped: true }));
    assert_eq!(w.text(), doc);
    let plain = markaround_search::fulltext::Query::new("ab").unwrap();
    let r = e.update(&mut w.cx, |e, _| {
        e.select_range(header..header + 2);
        e.find_replace(view, &plain, "a|b")
    });
    assert_eq!(r, Ok(crate::find::Replaced::Done { skipped: false }));
    assert!(
        w.text()
            .starts_with("Intro ab\n\n| a\\|b | cd |\n|----|----|\n| xab |"),
        "{}",
        w.text()
    );
    assert_eq!(
        w.selected().0,
        w.text().find("xab").unwrap() + 1,
        "the next match"
    );
}

/// In Live Preview, the current match shows its syntax, as the caret does.
#[gpui_kit::test]
fn the_current_match_reveals_its_syntax(cx: &mut TestAppContext) {
    let mut w = window(cx, b"# Title\n\nsome **bold** text\n");
    let e = w.editor();
    let away = e.update(&mut w.cx, |e, _| e.line_view(2).display);
    assert_eq!(away, "some bold text");
    w.keys(&format!("{M}-f"));
    w.typed("bold");
    let shown = e.update(&mut w.cx, |e, _| e.line_view(2).display);
    assert_eq!(shown, "some **bold** text");
}

/// An edit while the bar is open (typing, an Agent Edit, Undo) is searched
/// again; meanwhile no match is shown at a stale offset.
#[gpui_kit::test]
fn edits_while_open_keep_the_matches_current(cx: &mut TestAppContext) {
    let mut w = window(cx, b"cat\ncat\n");
    w.keys(&format!("{M}-f"));
    w.typed("cat");
    assert_eq!(w.count(), "1 of 2");
    // Typed in the Document: a new match, and the old ones moved.
    let e = w.editor();
    e.update(&mut w.cx, |e, cx| {
        e.move_to(0, false, false);
        e.insert("cat ", false);
        cx.notify();
    });
    // Before the search runs again, the matches shown were carried along.
    for (m, _) in w.highlights() {
        assert_eq!(m, "cat");
    }
    w.settle();
    assert_eq!(w.count(), "3 matches");
    assert_eq!(w.highlights().len(), 3);
    // An Agent Edit.
    let edit = markaround_text::agent::Replacement {
        old: "cat\ncat".into(),
        new: "dog\ndog".into(),
        all: false,
    };
    e.update(&mut w.cx, |e, cx| e.apply_agent_edit(&[edit], cx))
        .unwrap();
    w.settle();
    assert_eq!(w.text(), "cat dog\ndog\n");
    assert_eq!(w.count(), "1 match");
    assert_eq!(w.highlights(), [("cat".into(), false)]);
    // Undo.
    w.edit(|e| e.undo());
    assert_eq!(w.count(), "3 matches");
    for (m, _) in w.highlights() {
        assert_eq!(m, "cat");
    }
}

/// Reloading from disk is an edit like any other: the matches are found
/// again, whether the reload edits the text or, for a file no longer
/// UTF-8, starts a new Buffer.
#[gpui_kit::test]
fn a_reload_finds_the_matches_again(cx: &mut TestAppContext) {
    let mut w = window(cx, b"cat cat cat\n");
    w.keys(&format!("{M}-f"));
    w.typed("cat");
    w.keys(&format!("{M}-g {M}-g"));
    assert_eq!(w.count(), "3 of 3");
    let path = w.editor().read_with(&w.cx, |e, _| e.path.clone()).unwrap();
    std::fs::write(&path, b"cat\n").unwrap();
    w.edit(|e| e.reload());
    assert_eq!(w.text(), "cat\n");
    assert_eq!(w.highlights().len(), 1);
    w.keys(&format!("{M}-g"));
    assert_eq!(w.count(), "1 of 1");
    std::fs::write(&path, b"\xff cat cat\n").unwrap();
    w.edit(|e| e.reload());
    assert!(w.text().ends_with(" cat cat\n"));
    assert_eq!(w.highlights().len(), 2);
    w.keys(&format!("{M}-g"));
    assert_eq!(w.count(), "1 of 2");
}

/// Each Pane has its own bar: the other Pane's View of the same Document
/// shows none of its matches.
#[gpui_kit::test]
fn each_pane_has_its_own_bar(cx: &mut TestAppContext) {
    let mut w = window(cx, b"cat cat\n");
    w.keys(&format!("{M}-f"));
    w.typed("cat");
    w.keys("escape");
    let ws = w.ws.clone();
    w.cx.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.split(crate::workspace::SplitAxis::Right, window, cx)
        })
    });
    w.settle();
    assert!(
        w.ws.read_with(&w.cx, |ws, _| ws.find_bar().is_none()),
        "the new pane has no bar yet"
    );
    w.keys(&format!("{M}-f"));
    w.typed("t");
    assert_eq!(w.count(), "1 of 2");
    // The first pane's view (parked) shows nothing.
    let e = w.editor();
    let (views, here) = e.read_with(&w.cx, |e, _| (e.view_count(), e.view_id()));
    assert_eq!(views, 2);
    let others: Vec<bool> = w.ws.read_with(&w.cx, |ws, cx| {
        ws.all_view_ids()
            .into_iter()
            .filter(|v| *v != here)
            .map(|v| e.read(cx).has_find_marks(v))
            .collect()
    });
    assert_eq!(others, [false]);
    assert!(e.read_with(&w.cx, |e, _| e.has_find_marks(here)));
}

/// Split, with the first pane's bar open on "cat cat cat" and the
/// keyboard in the new (second) pane's Document. The first pane's bar and
/// view.
fn split_with_the_first_bar_open(w: &mut Win) -> (Entity<FindBar>, crate::views::ViewId) {
    w.keys(&format!("{M}-f"));
    w.typed("cat");
    let ws = w.ws.clone();
    w.cx.update(|window, cx| {
        ws.update(cx, |ws, cx| {
            ws.split(crate::workspace::SplitAxis::Right, window, cx)
        })
    });
    w.settle();
    assert!(w.ws.read_with(&w.cx, |ws, _| ws.second_focused_for_tests()));
    assert!(w.editor_focused());
    let (bar, view) = w.ws.read_with(&w.cx, |ws, _| ws.pane_for_tests(false));
    (bar.unwrap(), view.unwrap())
}

/// The selection of view `view`.
fn selection_of(w: &mut Win, view: crate::views::ViewId) -> (usize, usize) {
    let e = w.editor();
    e.update(&mut w.cx, |e, _| {
        e.with_view(view, |e| (e.sel().start, e.sel().end))
    })
    .unwrap()
}

/// With the keyboard in the other pane's Find field, that pane is the
/// focused one: Cmd/Ctrl+G walks its matches, and the keyboard stays.
#[gpui_kit::test]
fn keys_in_the_other_panes_bar_act_on_that_pane(cx: &mut TestAppContext) {
    let mut w = window(cx, b"cat cat cat\n");
    let (bar, view) = split_with_the_first_bar_open(&mut w);
    assert_eq!(selection_of(&mut w, view), (0, 3));
    let (q, _) = bar.read_with(&w.cx, |b, _| b.fields_for_tests());
    let f = w.cx.update(|_, cx| q.read(cx).focus_handle(cx));
    w.cx.update(|window, cx| window.focus(&f, cx));
    w.settle();
    w.keys(&format!("{M}-g"));
    assert_eq!(selection_of(&mut w, view), (4, 7));
    assert!(!w.ws.read_with(&w.cx, |ws, _| ws.second_focused_for_tests()));
    assert!(
        w.cx.update(|window, _| f.is_focused(window)),
        "the field keeps the keyboard"
    );
    let (second_bar, _) = w.ws.read_with(&w.cx, |ws, _| ws.pane_for_tests(true));
    assert!(second_bar.is_none(), "no bar opened in the other pane");
}

/// A click on a button of the other pane's bar focuses that pane, but
/// leaves the keyboard in the bar, not in its Document.
#[gpui_kit::test]
fn a_click_in_the_other_panes_bar_keeps_the_keyboard_there(cx: &mut TestAppContext) {
    let mut w = window(cx, b"cat cat cat\n");
    let (bar, view) = split_with_the_first_bar_open(&mut w);
    let next = w.cx.debug_bounds("find-next").expect("the bar is drawn");
    w.cx.simulate_click(next.center(), gpui_kit::Modifiers::none());
    w.settle();
    assert_eq!(selection_of(&mut w, view), (4, 7));
    assert!(!w.ws.read_with(&w.cx, |ws, _| ws.second_focused_for_tests()));
    let in_bar =
        w.cx.update(|window, cx| bar.read(cx).focus_handle(cx).contains_focused(window, cx));
    assert!(in_bar);
    let e = w.editor();
    let in_view = w.cx.update(|window, cx| {
        e.read(cx)
            .focus_of(view)
            .is_some_and(|f| f.contains_focused(window, cx))
    });
    assert!(!in_view, "the Document did not take the keyboard");
}

/// Find Next does nothing under an overlay, or with no Document open.
#[gpui_kit::test]
fn find_next_waits_for_an_overlay_and_needs_a_document(cx: &mut TestAppContext) {
    let mut w = window_in_folder(cx, b"cat cat\n");
    w.keys(&format!("{M}-f"));
    w.typed("cat");
    w.keys("escape");
    assert_eq!(w.selected(), (0, 3));
    w.keys(&format!("{M}-p"));
    assert!(w.ws.read_with(&w.cx, |ws, _| ws.overlay_open_for_tests()));
    w.keys(&format!("{M}-g"));
    assert!(w.ws.read_with(&w.cx, |ws, _| ws.overlay_open_for_tests()));
    assert_eq!(w.selected(), (0, 3));
    w.keys("escape");
    let bar = w.bar();
    let ws = w.ws.clone();
    w.cx.update(|window, cx| ws.update(cx, |ws, cx| ws.close_tab(0, window, cx)));
    w.settle();
    w.keys(&format!("{M}-g"));
    assert!(!bar.read_with(&w.cx, |b, _| b.is_open()));
}

/// A pane left with no Document stops its bar's search.
#[gpui_kit::test]
fn a_pane_with_no_document_stops_its_search(cx: &mut TestAppContext) {
    // Large enough to be searched only after a pause in typing.
    let doc = "cat\n".repeat(80_000);
    let mut w = window_in_folder(cx, doc.as_bytes());
    w.keys(&format!("{M}-f"));
    w.cx.simulate_input("c");
    w.cx.run_until_parked();
    let bar = w.bar();
    assert!(bar.read_with(&w.cx, |b, _| b.searching_for_tests()));
    let ws = w.ws.clone();
    w.cx.update(|window, cx| ws.update(cx, |ws, cx| ws.close_tab(0, window, cx)));
    w.cx.run_until_parked();
    assert!(!bar.read_with(&w.cx, |b, _| b.searching_for_tests()));
}

/// The bar is in the keyboard order: Tab from the Find field moves on, and
/// never types a tab into it.
#[gpui_kit::test]
fn tab_moves_out_of_the_find_field(cx: &mut TestAppContext) {
    let mut w = window(cx, b"cat\n");
    w.keys(&format!("{M}-f"));
    w.typed("cat");
    w.keys("tab");
    assert!(!w.query_focused());
    let q = w.bar().read_with(&w.cx, |b, cx| b.query_for_tests(cx));
    assert_eq!(q, "cat");
    w.keys("shift-tab");
    assert!(w.query_focused());
}

/// Issue #138: Tab from Find went through six buttons before Replace, so
/// the replacement typed straight after it was lost.
#[gpui_kit::test]
fn tab_goes_from_find_to_replace(cx: &mut TestAppContext) {
    let mut w = window(cx, b"cat\n");
    w.keys(REPLACE);
    w.typed("cat");
    w.keys("tab");
    w.typed("dog");
    let (_, replacement) = w.bar().read_with(&w.cx, |b, _| b.fields_for_tests());
    let typed = replacement.read_with(&w.cx, |r, _| r.value().to_string());
    assert_eq!(typed, "dog");
    // The buttons come after both, and Shift+Tab goes back the same way.
    w.keys("tab");
    let in_replace = |w: &mut Win| {
        let f = replacement.read_with(&w.cx, |r, cx| r.focus_handle(cx));
        w.cx.update(|window, _| f.is_focused(window))
    };
    assert!(!in_replace(&mut w) && !w.query_focused());
    w.keys("shift-tab");
    assert!(in_replace(&mut w));
    w.keys("shift-tab");
    assert!(w.query_focused());
}

/// More matches than the cap show as "10,000+".
#[gpui_kit::test]
fn the_count_is_capped(cx: &mut TestAppContext) {
    let doc = "a ".repeat(MAX_MATCHES + 5);
    let mut w = window(cx, doc.as_bytes());
    w.keys(&format!("{M}-f"));
    w.typed("a");
    assert_eq!(w.count(), "1 of 10,000+");
}

/// Replace pressed before the query is built waits for the search in
/// flight to build it, off the UI thread, then replaces with the text the
/// Replace field held when it was pressed.
#[gpui_kit::test]
fn replace_waits_for_the_query_being_built(cx: &mut TestAppContext) {
    // Large enough to be searched only after a pause in typing.
    let doc = "cat\n".repeat(80_000);
    let mut w = window(cx, doc.as_bytes());
    w.keys(REPLACE);
    w.cx.simulate_input("cat");
    w.cx.run_until_parked();
    w.set_replacement("dog");
    let bar = w.bar();
    bar.update(&mut w.cx, |b, cx| b.replace_all(cx));
    assert_eq!(
        bar.read_with(&w.cx, |b, cx| b.built_for_tests(cx)),
        (false, true),
        "not built on the UI thread: waiting"
    );
    w.set_replacement("emu");
    assert_eq!(w.text(), doc);
    w.settle();
    assert_eq!(w.text(), "dog\n".repeat(80_000));
    assert_eq!(w.count(), "No results · Replaced 80,000");
    // A Replace waiting for a query that changes before it is built is
    // dropped: it was for the query before.
    w.edit(|e| {
        e.undo();
    });
    let (q, _) = bar.read_with(&w.cx, |b, _| b.fields_for_tests());
    w.cx.update(|window, cx| q.update(cx, |q, cx| q.set_value("ca", window, cx)));
    w.cx.run_until_parked();
    bar.update(&mut w.cx, |b, cx| b.replace_all(cx));
    assert!(bar.read_with(&w.cx, |b, cx| b.built_for_tests(cx)).1);
    w.cx.update(|window, cx| q.update(cx, |q, cx| q.set_value("c", window, cx)));
    w.settle();
    assert_eq!(w.text(), doc);
}

/// In Source Mode, Replace looks for a table only around its match: a
/// table row without a pipe (GFM continues the table) is still a Cell
/// Edit, and a match in plain text far from any table is replaced as text.
#[gpui_kit::test]
fn source_mode_replace_finds_a_table_row_without_pipes(cx: &mut TestAppContext) {
    let doc = "| a |\n|---|\nbee\n\nplain bee\n";
    let mut w = window(cx, doc.as_bytes());
    w.edit(|e| e.set_view_mode(ViewMode::Source));
    let e = w.editor();
    let view = e.read_with(&w.cx, |e, _| e.view_id());
    let q = markaround_search::fulltext::Query::new("bee").unwrap();
    let row = doc.find("bee").unwrap();
    w.edit(|e| e.select_range(row..row + 3));
    let done = e.update(&mut w.cx, |e, _| e.find_replace(view, &q, "x|y"));
    assert_eq!(done, Ok(super::Replaced::Done { skipped: false }));
    assert!(w.text().starts_with("| a |\n|---|\nx\\|y"), "{}", w.text());
    let plain = w.text().find("plain bee").unwrap() + "plain ".len();
    assert_eq!(w.selected(), (plain, plain + 3), "on to the next match");
    let done = e.update(&mut w.cx, |e, _| e.find_replace(view, &q, "x|y"));
    assert_eq!(done, Ok(super::Replaced::Done { skipped: false }));
    assert!(w.text().ends_with("\n\nplain x|y\n"), "{}", w.text());
}

/// In Reading Mode the bar has no Show Replace toggle: Replace can't be.
#[gpui_kit::test]
fn reading_mode_has_no_replace_toggle(cx: &mut TestAppContext) {
    let mut w = window(cx, b"cat\n");
    w.keys(&format!("{M}-f"));
    assert!(w.cx.debug_bounds("find-toggle-replace").is_some());
    w.edit(|e| e.set_view_mode(ViewMode::Reading));
    w.settle();
    assert!(w.cx.debug_bounds("find-toggle-replace").is_none());
}

/// After Replace All adds a table row's leading pipe, a lone caret that
/// was at the row's start is in the cell, not before the pipe.
#[gpui_kit::test]
fn a_lone_caret_settles_in_its_cell_after_replace(cx: &mut TestAppContext) {
    let doc = "a | b\n--|--\nxy | z\n";
    let mut w = window(cx, doc.as_bytes());
    let row = doc.find("xy |").unwrap();
    // Inside the match: the edit replacing it starts at the row's start.
    w.edit(|e| e.select_range(row + 1..row + 1));
    let e = w.editor();
    let view = e.read_with(&w.cx, |e, _| e.view_id());
    let q = markaround_search::fulltext::Query::new("xy").unwrap();
    let r = e
        .update(&mut w.cx, |e, _| e.find_replace_all(view, &q, "# q"))
        .unwrap();
    assert_eq!(r.replaced, 1);
    assert!(w.text().contains("\n|# q"), "{}", w.text());
    assert_eq!(w.selected(), (row + 1, row + 1), "inside the cell");
}

/// What the last Replace did is said until the Document is edited some
/// other way, or the bar searches another Document; and where the bar was
/// about to go is not taken to the next Document.
#[gpui_kit::test]
fn the_replace_note_and_a_pending_go_do_not_outlive_their_document(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let big = dir.path().join("big.md");
    let small = dir.path().join("small.md");
    // Large enough to be searched only after a pause in typing.
    std::fs::write(&big, "cat\n".repeat(80_000)).unwrap();
    std::fs::write(&small, "x cat cat\n").unwrap();
    let mut w = window_on(cx, vec![big, small], dir);
    if !w.text().starts_with("x cat") {
        w.keys("ctrl-tab");
    }
    assert!(w.text().starts_with("x cat"));
    w.keys(REPLACE);
    w.typed("cat");
    w.set_replacement("dog");
    w.bar().update(&mut w.cx, |b, cx| b.replace_all(cx));
    w.settle();
    assert!(w.count().ends_with("Replaced 2"), "{}", w.count());
    w.edit(|e| {
        e.undo();
    });
    assert_eq!(w.count(), "2 matches");
    w.bar().update(&mut w.cx, |b, cx| b.replace_all(cx));
    w.settle();
    assert!(w.count().ends_with("Replaced 2"), "{}", w.count());
    w.edit(|e| {
        e.undo();
        e.select_range(0..0);
    });
    // To the big Document with a search for "ca" pending there, then back
    // before it lands: the small one's caret stays where it was.
    w.keys("ctrl-tab");
    assert!(!w.count().contains("Replaced"), "{}", w.count());
    let bar = w.bar();
    let (q, _) = bar.read_with(&w.cx, |b, _| b.fields_for_tests());
    w.cx.update(|window, cx| q.update(cx, |q, cx| q.set_value("ca", window, cx)));
    w.cx.run_until_parked();
    w.keys("ctrl-tab");
    assert!(w.text().starts_with("x cat"));
    w.settle();
    assert_eq!(w.selected(), (0, 0));
}

/// Past the cap every match is still walked to, both ways round, and
/// painted; the count stays "10,000+".
#[gpui_kit::test]
fn matches_past_the_cap_are_walked_and_painted(cx: &mut TestAppContext) {
    let n = MAX_MATCHES + 5;
    let doc = "a ".repeat(n);
    let at = |i: usize| (2 * i, 2 * i + 1);
    let mut w = window(cx, doc.as_bytes());
    w.keys(&format!("{M}-f"));
    w.typed("a");
    assert_eq!(w.selected(), at(0));
    // Previous from the first wraps to the Document's last match.
    w.keys(&format!("{M}-shift-g"));
    assert_eq!(w.selected(), at(n - 1));
    assert_eq!(w.count(), "10,000+ matches");
    w.keys(&format!("{M}-shift-g"));
    assert_eq!(w.selected(), at(n - 2));
    w.keys(&format!("{M}-g"));
    w.keys(&format!("{M}-g"));
    assert_eq!(w.selected(), at(0), "Next from the last wraps to the first");
    // From the last match kept, Next goes on past it.
    w.edit(|e| e.select_range(2 * (MAX_MATCHES - 1)..2 * (MAX_MATCHES - 1) + 1));
    assert_eq!(w.count(), "10,000 of 10,000+");
    w.keys(&format!("{M}-g"));
    assert_eq!(w.selected(), at(MAX_MATCHES));
    // Every match is painted, past the cap too, the current one marked.
    let lit = w.highlights();
    assert_eq!(lit.len(), n);
    assert_eq!(lit.iter().filter(|(_, current)| *current).count(), 1);
    assert!(lit[MAX_MATCHES].1);
}

/// Replace All on a 5 MB Document with many matches is one edit made in
/// one pass. Run with `--ignored --nocapture` for the time it takes.
#[gpui_kit::test]
#[ignore]
fn replace_all_on_five_megabytes_times(cx: &mut TestAppContext) {
    // 100,000 lines of about 50 bytes, 4 matches a line: 400,000 matches,
    // and a table to look through.
    let mut doc = String::from("| a | b |\n|---|---|\n| cat | dog |\n\n");
    while doc.len() < 5 << 20 {
        doc.push_str("the cat sat on the cat mat, a cat and a cat.\n");
    }
    let mut w = window(cx, doc.as_bytes());
    w.keys(REPLACE);
    let t = std::time::Instant::now();
    w.typed("cat");
    eprintln!("search as typed: {:?}", t.elapsed());
    assert_eq!(w.count(), "1 of 10,000+");
    w.set_replacement("tiger");
    let e = w.editor();
    let view = e.read_with(&w.cx, |e, _| e.view_id());
    let q = markaround_search::fulltext::Query::new("cat").unwrap();
    let t = std::time::Instant::now();
    let r = e
        .update(&mut w.cx, |e, _| e.find_replace_all(view, &q, "tiger"))
        .unwrap();
    let took = t.elapsed();
    eprintln!(
        "Replace All of {} matches in {} bytes: {took:?}",
        r.replaced,
        doc.len()
    );
    assert_eq!(r.skipped, 0);
    assert!(r.replaced > 400_000);
    let t = std::time::Instant::now();
    w.edit(|e| e.undo());
    eprintln!("its Undo: {:?}", t.elapsed());
    assert_eq!(w.text(), doc);
}

/// With the keyboard in the Find field, each of the bar's keys reaches its
/// own Action, past the field's own bindings (gpui-kit's Search, Replace
/// and Escape), with every other binding of the app in place.
#[gpui_kit::test]
fn the_bar_keys_work_in_the_find_field(cx: &mut TestAppContext) {
    use gpui_kit::Action;
    let mut w = window(cx, b"cat\n");
    w.keys(&format!("{M}-f"));
    let (q, _) = w.bar().read_with(&w.cx, |b, _| b.fields_for_tests());
    let focus = w.cx.update(|_, cx| q.read(cx).focus_handle(cx));
    let fired: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>> = Default::default();
    let log = fired.clone();
    let _watch = w.cx.update(|_, cx| {
        cx.observe_keystrokes(move |ev, _, _| {
            if let Some(a) = &ev.action {
                log.borrow_mut().push(a.name());
            }
        })
    });
    let actions: Vec<Box<dyn Action>> = vec![
        Box::new(super::Find),
        Box::new(super::FindReplace),
        Box::new(super::FindNext),
        Box::new(super::FindPrevious),
        Box::new(crate::overlay::ToggleMatchCase),
        Box::new(super::ToggleWholeWord),
        Box::new(crate::overlay::ToggleRegex),
        // Last: it closes the bar.
        Box::new(super::CloseFind),
    ];
    for action in actions {
        // The last binding takes precedence.
        let binding =
            w.cx.update(|window, _| window.bindings_for_action_in(&*action, &focus).pop())
                .unwrap_or_else(|| panic!("{}: no key binding in the field", action.name()));
        w.cx.update(|window, cx| window.focus(&focus, cx));
        fired.borrow_mut().clear();
        let keys: Vec<String> = binding
            .keystrokes()
            .iter()
            .map(|k| {
                let (m, mut s) = (k.inner().modifiers, String::new());
                for (on, name) in [
                    (m.control, "ctrl-"),
                    (m.alt, "alt-"),
                    (m.shift, "shift-"),
                    (m.platform, "cmd-"),
                ] {
                    if on {
                        s.push_str(name);
                    }
                }
                s + &k.inner().key
            })
            .collect();
        w.keys(&keys.join(" "));
        assert_eq!(
            fired.borrow().last().copied(),
            Some(action.name()),
            "{} ({keys:?})",
            action.name()
        );
    }
    // Folder search's own key, pressed in the Find field, opens Folder
    // search, though gpui-kit binds it to its field's Replace on macOS.
    w.keys(&format!("{M}-f"));
    assert!(w.query_focused());
    fired.borrow_mut().clear();
    let folder = if cfg!(target_os = "macos") {
        "cmd-shift-f"
    } else {
        "ctrl-shift-f"
    };
    w.keys(folder);
    assert_eq!(
        fired.borrow().last().copied(),
        Some(crate::overlay::SearchFolder.name())
    );
    assert!(w.ws.read_with(&w.cx, |ws, _| ws.overlay_open_for_tests()));
}
