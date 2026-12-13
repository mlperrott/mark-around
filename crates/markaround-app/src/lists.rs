//! Enter, Tab and Shift+Tab in lists and block quotes (PRD 4.3). Enter on
//! a list item or quote line carries its prefix to the new line, or ends
//! the list on an empty item (`markaround_syntax::continuation`); Tab and
//! Shift+Tab on list lines run Indent and Outdent. Whether a line is a
//! list item or quote line comes from pulldown-cmark through the block
//! index (ADR-0003), in Source Mode as in Live Preview, so code, math,
//! HTML, tables, headings and Front Matter are left alone; each is one
//! undo step of minimal edits to the caret's lines (ADR-0002). A line
//! whose prefix has no list or quote marker never reaches the index.

use crate::Editor;
use markaround_syntax::commands::Command;
use markaround_syntax::continuation::{self, Lines, Role};
use markaround_text::Buffer;

/// The buffer, line by line, for `continuation::role`.
struct BufferLines<'a>(&'a Buffer);

impl Lines for BufferLines<'_> {
    fn line_of(&self, offset: usize) -> usize {
        self.0.line_of(offset)
    }
    fn line_start(&self, line: usize) -> usize {
        self.0.line_start(line)
    }
    fn line_text(&self, line: usize) -> String {
        self.0.line_text(line)
    }
    fn slice(&self, range: std::ops::Range<usize>) -> Option<String> {
        self.0.slice(range)
    }
}

impl Editor {
    /// What `line` is to Enter and Tab, from the block index.
    fn line_role(&mut self, line: usize) -> Option<Role> {
        self.list_index();
        continuation::role(self.live.blocks(), &BufferLines(&self.buffer), line)
    }

    /// Enter (without Shift) in a list item or block quote, as one undo
    /// step. Returns false where Enter is a plain line break: outside them,
    /// in code, math, HTML, a table, a heading or Front Matter, or with
    /// the selection over more than one line.
    pub(crate) fn list_enter(&mut self) -> bool {
        if self.locked() {
            return false;
        }
        self.end_composition();
        let sel = self.sel();
        let line = self.buffer.line_of(sel.start);
        if self.buffer.line_of(sel.end) != line {
            return false;
        }
        // The cheap check first: most lines have no marker.
        let text = self.buffer.line_text(line);
        if continuation::prefix(&text).is_none() || self.cell_cursor().is_some() {
            return false;
        }
        let Some(role) = self.line_role(line) else {
            return false;
        };
        let start = self.buffer.line_start(line);
        let eol = self.buffer.line_ending().as_str();
        let Some(out) = continuation::enter(&text, start, self.anchor, self.caret, eol, role)
        else {
            return false;
        };
        let Some((range, with)) = out.splice(&text, start) else {
            return false;
        };
        self.apply_planned(range, &with, out.anchor, out.caret)
    }

    /// Tab (Shift+Tab, `back`) with the selection starting on a line where
    /// a list item starts: Indent (Outdent). Returns false when it is not
    /// on one, or changed nothing there (a top-level item has nothing to
    /// outdent), so the key does what it does elsewhere: Shift+Tab still
    /// leaves the Document, the only way the keyboard reaches the
    /// external-change banner.
    pub(crate) fn list_tab(&mut self, back: bool) -> bool {
        if self.locked() {
            return false;
        }
        let line = self.buffer.line_of(self.sel().start);
        if continuation::prefix(&self.buffer.line_text(line)) != Some(Role::Item)
            || self.cell_cursor().is_some()
            || self.line_role(line) != Some(Role::Item)
        {
            return false;
        }
        let cmd = if back {
            Command::Outdent
        } else {
            Command::Indent
        };
        self.try_command(cmd)
    }
}

#[cfg(test)]
mod tests {
    use crate::live::ViewMode;
    use crate::workspace::Workspace;
    use crate::Editor;
    use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

    /// The platform's modifier for Undo.
    const M: &str = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    struct W {
        e: Entity<Editor>,
        cx: VisualTestContext,
        _d: tempfile::TempDir,
    }

    impl W {
        /// A Workspace window with all key bindings, showing a file holding
        /// `text` in `mode`, with the keyboard in its Editor.
        fn new(cx: &mut TestAppContext, text: &str, mode: ViewMode) -> W {
            let d = tempfile::tempdir().unwrap();
            let path = d.path().join("a.md");
            std::fs::write(&path, text).unwrap();
            crate::ribbon::init_for_tests(cx);
            cx.update(crate::bind_all_keys);
            let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
            let keep = slot.clone();
            let w = cx.add_window(move |window, cx| {
                let ws = cx.new(|cx| Workspace::new(None, vec![path], window, cx));
                *keep.borrow_mut() = Some(ws.clone());
                gpui_kit::base::Root::new(ws, window, cx)
            });
            let ws: Entity<Workspace> = slot.borrow().clone().unwrap();
            let mut vcx = VisualTestContext::from_window(w.into(), cx);
            vcx.run_until_parked();
            let e = ws.read_with(&vcx, |ws, _| ws.active_editor().cloned().unwrap());
            let focus = e.read_with(&vcx, |e, _| e.focus.clone());
            vcx.update(|window, cx| window.focus(&focus, cx));
            e.update(&mut vcx, |e, _| e.set_view_mode(mode));
            vcx.run_until_parked();
            W { e, cx: vcx, _d: d }
        }

        fn keys(&mut self, keys: &str) {
            self.cx.simulate_keystrokes(keys);
            self.cx.run_until_parked();
        }

        fn type_text(&mut self, s: &str) {
            self.cx.simulate_input(s);
            self.cx.run_until_parked();
        }

        fn text(&self) -> String {
            self.e.read_with(&self.cx, |e, _| e.buffer.text())
        }

        /// The text with the caret at `|` (and the anchor at `^` if apart).
        fn shown(&self) -> String {
            let (anchor, caret) = self.e.read_with(&self.cx, |e, _| (e.anchor, e.caret));
            let mut t = self.text();
            if anchor != caret {
                t.insert(anchor.max(caret), if anchor > caret { '^' } else { '|' });
                t.insert(anchor.min(caret), if anchor > caret { '|' } else { '^' });
            } else {
                t.insert(caret, '|');
            }
            t
        }

        /// Put the caret at `|` in `marked`, which must be the text with it.
        fn put(&mut self, marked: &str) {
            let at = marked.find('|').unwrap();
            assert_eq!(marked.replace('|', ""), self.text());
            self.e
                .update(&mut self.cx, |e, _| e.move_to(at, false, false));
        }

        fn caret_at(&mut self, at: usize) {
            self.e
                .update(&mut self.cx, |e, _| e.move_to(at, false, false));
        }

        fn caret(&self) -> usize {
            self.e.read_with(&self.cx, |e, _| e.caret)
        }

        fn document_focused(&mut self) -> bool {
            let focus = self.e.read_with(&self.cx, |e, _| e.focus.clone());
            self.cx.update(|window, _| focus.is_focused(window))
        }
    }

    const MODES: [ViewMode; 2] = [ViewMode::Live, ViewMode::Source];

    /// Press `keys` on `before` (caret at `|`) and expect `after`, in Live
    /// Preview and Source Mode.
    fn check(cx: &mut TestAppContext, keys: &str, cases: &[(&str, &str)]) {
        for mode in MODES {
            for (before, after) in cases {
                let mut w = W::new(cx, &before.replace('|', ""), mode);
                w.put(before);
                w.keys(keys);
                assert_eq!(w.shown(), *after, "{keys} on {before:?} in {mode:?}");
            }
        }
    }

    #[gpui_kit::test]
    fn enter_continues_each_kind_of_item(cx: &mut TestAppContext) {
        check(
            cx,
            "enter",
            &[
                ("- one|\n", "- one\n- |\n"),
                ("* one|\n", "* one\n* |\n"),
                ("+ one|\n", "+ one\n+ |\n"),
                ("1. one|\n", "1. one\n2. |\n"),
                ("9) nine|\n", "9) nine\n10) |\n"),
                ("- [ ] task|\n", "- [ ] task\n- [ ] |\n"),
                ("- [x] done|\n", "- [x] done\n- [ ] |\n"),
                ("> quote|\n", "> quote\n> |\n"),
                ("> > deep|\n", "> > deep\n> > |\n"),
                ("> - in quote|\n", "> - in quote\n> - |\n"),
                ("> [!NOTE]\n> alert|\n", "> [!NOTE]\n> alert\n> |\n"),
                ("- a\n  - nested|\n", "- a\n  - nested\n  - |\n"),
                // At the very end of the Document, with no line break.
                ("- one|", "- one\n- |"),
                // In the middle, the item splits.
                ("- buy |milk\n", "- buy \n- |milk\n"),
                ("1. a|b\n", "1. a\n2. |b\n"),
                // Lines below are not renumbered, nor touched at all.
                ("1. a|\n2. b\n3. c\n", "1. a\n2. |\n2. b\n3. c\n"),
                (
                    "text\n\n- a|\n\nmore *x*  \n",
                    "text\n\n- a\n- |\n\nmore *x*  \n",
                ),
            ],
        );
    }

    #[gpui_kit::test]
    fn enter_on_an_empty_item_leaves_the_list(cx: &mut TestAppContext) {
        check(
            cx,
            "enter",
            &[
                ("- a\n- |\n", "- a\n|\n"),
                ("1. a\n2. |\n", "1. a\n|\n"),
                ("- [ ] a\n- [ ] |\n", "- [ ] a\n|\n"),
                ("> a\n> |\n", "> a\n|\n"),
                ("> > a\n> > |\n", "> > a\n> |\n"),
                ("> - a\n> - |\n", "> - a\n> |\n"),
                // A nested item moves out a level first.
                ("- a\n  - b\n  - |\n", "- a\n  - b\n- |\n"),
                ("- a\n- |", "- a\n|"),
            ],
        );
    }

    /// Enter, Enter at the Document's end: the second press sees the new
    /// empty item (the block index is up to date) and ends the list.
    #[gpui_kit::test]
    fn enter_twice_ends_the_list(cx: &mut TestAppContext) {
        for mode in MODES {
            let mut w = W::new(cx, "- one", mode);
            w.put("- one|");
            w.keys("enter");
            assert_eq!(w.shown(), "- one\n- |", "{mode:?}");
            w.keys("enter");
            assert_eq!(w.shown(), "- one\n|", "{mode:?}");
            w.keys("enter");
            assert_eq!(w.shown(), "- one\n\n|", "{mode:?}");
        }
    }

    #[gpui_kit::test]
    fn enter_keeps_crlf(cx: &mut TestAppContext) {
        check(
            cx,
            "enter",
            &[
                ("- a\r\n- b|\r\n", "- a\r\n- b\r\n- |\r\n"),
                ("1. a|b\r\n", "1. a\r\n2. |b\r\n"),
                ("- a\r\n- |\r\n", "- a\r\n|\r\n"),
            ],
        );
    }

    /// Where Enter is a plain line break: outside lists and quotes, and in
    /// code, math, HTML and Front Matter, where a `- ` is text.
    #[gpui_kit::test]
    fn enter_is_a_line_break_outside_lists(cx: &mut TestAppContext) {
        check(
            cx,
            "enter",
            &[
                ("plain|\n", "plain\n|\n"),
                ("```\n- a|\n```\n", "```\n- a\n|\n```\n"),
                (
                    "- item\n\n  ```\n  - x|\n  ```\n",
                    "- item\n\n  ```\n  - x\n|\n  ```\n",
                ),
                ("    - code|\n", "    - code\n|\n"),
                ("$$\n2. x|\n$$\n", "$$\n2. x\n|\n$$\n"),
                ("para\n2. x|\n", "para\n2. x\n|\n"),
                ("<div>\n- a|\n</div>\n", "<div>\n- a\n|\n</div>\n"),
                // Front Matter is YAML or TOML, not Markdown.
                ("---\ntags:\n- a|\n---\n", "---\ntags:\n- a\n|\n---\n"),
                ("+++\n# - a|\n+++\n", "+++\n# - a\n|\n+++\n"),
                // A lazy continuation line has no marker of its own.
                ("- a\nlazy|\n", "- a\nlazy\n|\n"),
            ],
        );
    }

    /// Finding 1 of the Neon review: Source Mode reads the same block
    /// index as Live Preview, so blank lines and long blocks do not fool
    /// it, either way.
    #[gpui_kit::test]
    fn blank_lines_and_long_blocks_do_not_fool_either_mode(cx: &mut TestAppContext) {
        let long = format!("```\n{}- a|\n```\n", "x\n".repeat(70));
        let long_after = long.replace("- a|", "- a\n|");
        check(
            cx,
            "enter",
            &[
                ("---\ntags:\n\n- a|\n---\n", "---\ntags:\n\n- a\n|\n---\n"),
                ("```\n\n- a|\n```\n", "```\n\n- a\n|\n```\n"),
                (&long, &long_after),
                ("<!--\n\n- a|\n-->\n", "<!--\n\n- a\n|\n-->\n"),
                // The other way: loose nested lists and footnote lists,
                // whose lines alone would be indented code.
                (
                    "- parent\n\n    - child|\n",
                    "- parent\n\n    - child\n    - |\n",
                ),
                ("- parent\n\n\t- child|\n", "- parent\n\n\t- child\n\t- |\n"),
                (
                    "[^1]: first\n\n    - item|\n",
                    "[^1]: first\n\n    - item\n    - |\n",
                ),
            ],
        );
        check(
            cx,
            "tab",
            &[
                ("```\n\n- a|\n```\n", "```\n\n- a\t|\n```\n"),
                (
                    "- parent\n\n    - a\n    - b|\n",
                    "- parent\n\n    - a\n      - b|\n",
                ),
            ],
        );
        check(
            cx,
            "shift-tab",
            &[("- parent\n\n    - child|\n", "- parent\n\n  - child|\n")],
        );
    }

    /// Finding 2: HTML, math and code nested in lists and quotes.
    #[gpui_kit::test]
    fn nested_raw_blocks_take_a_plain_line_break(cx: &mut TestAppContext) {
        check(
            cx,
            "enter",
            &[
                (
                    "- item\n\n  <div>\n  - a|\n  </div>\n",
                    "- item\n\n  <div>\n  - a\n|\n  </div>\n",
                ),
                (
                    "> <div>\n> - a|\n> </div>\n",
                    "> <div>\n> - a\n|\n> </div>\n",
                ),
                (
                    "- item\n\n  $$\n  2. x|\n  $$\n",
                    "- item\n\n  $$\n  2. x\n|\n  $$\n",
                ),
                ("> $$\n> 2. x|\n> $$\n", "> $$\n> 2. x\n|\n> $$\n"),
                ("> |    - code\n", "> \n|    - code\n"),
            ],
        );
    }

    /// A table row in a quote is text to Enter in Source Mode, though its
    /// prefix is a quote's.
    #[gpui_kit::test]
    fn a_quoted_table_row_takes_a_plain_line_break(cx: &mut TestAppContext) {
        let doc = "> | a | b |\n> |---|---|\n> | - c | d |\n";
        let mut w = W::new(cx, doc, ViewMode::Source);
        w.caret_at(doc.len() - 1);
        w.keys("enter");
        assert_eq!(w.text(), format!("{doc}\n"));
    }

    /// Finding 3: a marker that is paragraph text or a setext underline
    /// is not an item; in a quote, only the quote continues.
    #[gpui_kit::test]
    fn continuation_lines_and_setext_underlines_are_not_items(cx: &mut TestAppContext) {
        check(
            cx,
            "enter",
            &[
                (
                    "- first item\n  2. not a list|\n",
                    "- first item\n  2. not a list\n|\n",
                ),
                (
                    "> some para\n> 2. not a list|\n",
                    "> some para\n> 2. not a list\n> |\n",
                ),
                ("> some para\n> - |\n", "> some para\n> - \n|\n"),
                ("- heading\n  - |\n", "- heading\n  - \n|\n"),
            ],
        );
        check(
            cx,
            "tab",
            &[("- first item\n  2. not|\n", "- first item\n  2. not\t|\n")],
        );
    }

    #[gpui_kit::test]
    fn shift_enter_is_a_plain_line_break(cx: &mut TestAppContext) {
        check(
            cx,
            "shift-enter",
            &[("- one|\n", "- one\n|\n"), ("> q|\n", "> q\n|\n")],
        );
    }

    /// In a table cell Shift+Enter is still `<br>`, also with a list
    /// marker in the cell.
    #[gpui_kit::test]
    fn tables_keep_their_keys(cx: &mut TestAppContext) {
        let doc = "| - a | b |\n|---|---|\n| 1 | 2 |\n";
        let mut w = W::new(cx, doc, ViewMode::Live);
        w.caret_at(5);
        w.keys("shift-enter");
        assert_eq!(w.text(), "| - a<br> | b |\n|---|---|\n| 1 | 2 |\n");
        // Enter moves down a row, changing nothing.
        let mut w = W::new(cx, doc, ViewMode::Live);
        w.caret_at(5);
        w.keys("enter");
        assert_eq!(w.text(), doc);
        assert_eq!(w.caret(), doc.find("1 ").unwrap() + 1);
    }

    #[gpui_kit::test]
    fn each_enter_is_one_undo_step(cx: &mut TestAppContext) {
        for mode in MODES {
            let mut w = W::new(cx, "1. a\n", mode);
            w.put("1. a|\n");
            w.keys("enter");
            w.type_text("b");
            assert_eq!(w.shown(), "1. a\n2. b|\n");
            w.keys(&format!("{M}-z"));
            assert_eq!(w.text(), "1. a\n2. \n", "{mode:?}");
            w.keys(&format!("{M}-z"));
            assert_eq!(w.text(), "1. a\n", "{mode:?}");
            // Ending the list is one step too.
            w.put("1. a|\n");
            w.keys("enter enter");
            assert_eq!(w.text(), "1. a\n\n");
            w.keys(&format!("{M}-z"));
            assert_eq!(w.text(), "1. a\n2. \n", "{mode:?}");
        }
    }

    #[gpui_kit::test]
    fn reading_mode_ignores_enter(cx: &mut TestAppContext) {
        let mut w = W::new(cx, "- a\n", ViewMode::Reading);
        w.put("- a|\n");
        w.keys("enter");
        assert_eq!(w.text(), "- a\n");
    }

    #[gpui_kit::test]
    fn tab_and_shift_tab_indent_and_outdent_list_lines(cx: &mut TestAppContext) {
        check(
            cx,
            "tab",
            &[
                ("- a\n- b|\n", "- a\n  - b|\n"),
                ("1. a\n2. |b\n", "1. a\n   2. |b\n"),
                ("> - a\n> - b|\n", "> - a\n>   - b|\n"),
                ("- a\n- |\n", "- a\n  - |\n"),
                // Not a list line: a tab, as before.
                ("plain|\n", "plain\t|\n"),
                ("```\n- a|\n```\n", "```\n- a\t|\n```\n"),
            ],
        );
        check(
            cx,
            "shift-tab",
            &[
                ("- a\n  - b|\n", "- a\n- b|\n"),
                ("> - a\n>   - b|\n", "> - a\n> - b|\n"),
                // A top-level item has nothing to outdent.
                ("- a|\n", "- a|\n"),
            ],
        );
    }

    /// Shift+Tab outdents a nested item and stays; with nothing to
    /// outdent it leaves the Document, as off a list.
    #[gpui_kit::test]
    fn shift_tab_leaves_the_document_with_nothing_to_outdent(cx: &mut TestAppContext) {
        for (before, after, leaves) in [
            ("plain|\n", "plain\n", true),
            ("- a|\n", "- a\n", true),
            ("- a\n  - b|\n", "- a\n- b\n", false),
        ] {
            let mut w = W::new(cx, &before.replace('|', ""), ViewMode::Live);
            w.put(before);
            w.keys("shift-tab");
            assert_eq!(w.document_focused(), !leaves, "{before:?}");
            assert_eq!(w.text(), after);
        }
    }

    /// Tab with a selection over several list lines indents them all, as
    /// one undo step.
    #[gpui_kit::test]
    fn tab_indents_every_selected_list_line(cx: &mut TestAppContext) {
        let doc = "- a\n- b\n- c\n";
        let mut w = W::new(cx, doc, ViewMode::Live);
        w.e.update(&mut w.cx, |e, _| e.select_range(4..9));
        w.keys("tab");
        assert_eq!(w.text(), "- a\n  - b\n  - c\n");
        w.keys(&format!("{M}-z"));
        assert_eq!(w.text(), doc);
    }

    #[gpui_kit::test]
    fn tab_in_a_table_cell_still_moves_to_the_next_cell(cx: &mut TestAppContext) {
        let doc = "| - a | b |\n|---|---|\n";
        let mut w = W::new(cx, doc, ViewMode::Live);
        w.caret_at(5);
        w.keys("tab");
        assert_eq!(w.text(), doc);
        assert_eq!(w.caret(), 9);
    }
}
