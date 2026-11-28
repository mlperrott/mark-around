//! The Insert tab's commands (PRD 4.5): Link, Image, Horizontal Rule,
//! Footnote, Code Block and Math. Each is one undo step that only inserts
//! text (ADR-0002), in the Document's line ending. Inline ones replace or
//! wrap the selection; block ones go on their own block, as a table does
//! (`Editor::insert_block`), or wrap the selected lines.
//!
//! Link and Image ask for their parts in a dialog first; the code block
//! button offers a language list. The dialogs need gpui-kit's Root, which
//! every app window has.

use crate::Editor;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use std::ops::Range;
use std::path::Path;

/// The code block button's languages: info strings as GitHub knows them.
pub(crate) const LANGUAGES: &[&str] = &[
    "bash",
    "c",
    "cpp",
    "csharp",
    "css",
    "go",
    "html",
    "java",
    "javascript",
    "json",
    "kotlin",
    "markdown",
    "python",
    "ruby",
    "rust",
    "sql",
    "swift",
    "toml",
    "typescript",
    "yaml",
];

/// A link or image destination as written: in `<…>` when it has spaces,
/// angle brackets or unbalanced parentheses, which a bare one can't hold.
pub(crate) fn destination(url: &str) -> String {
    let url = url.trim().replace(['\r', '\n'], "");
    let mut depth = 0i32;
    let mut balanced = true;
    for c in url.chars() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                balanced &= depth >= 0;
            }
            _ => {}
        }
    }
    balanced &= depth == 0;
    if balanced && !url.contains(|c: char| c.is_whitespace() || c == '<' || c == '>') {
        return url;
    }
    format!("<{}>", url.replace('<', "\\<").replace('>', "\\>"))
}

/// A fenced code block's info string from what the user typed: its first
/// word, without backticks (they would end a backtick fence's info).
pub(crate) fn info_string(lang: &str) -> String {
    lang.split_whitespace()
        .next()
        .unwrap_or("")
        .replace('`', "")
}

/// A backtick fence longer than any run of backticks in `text`, so the
/// text can't close it; at least three.
pub(crate) fn fence_for(text: &str) -> String {
    let mut longest = 0;
    let mut run = 0;
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    "`".repeat((longest + 1).max(3))
}

/// The number after the highest numeric footnote label in `text`
/// (`[^3]` or `[^3]:`), so a new footnote never reuses one.
pub(crate) fn next_footnote(text: &str) -> u64 {
    let mut max = 0;
    let mut rest = text;
    while let Some(i) = rest.find("[^") {
        rest = rest.get(i + 2..).unwrap_or("");
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && rest.as_bytes().get(digits) == Some(&b']') {
            if let Some(n) = rest.get(..digits).and_then(|d| d.parse::<u64>().ok()) {
                max = max.max(n);
            }
        }
    }
    max + 1
}

/// The blockquote markers a line starts with (`> > `), which a fence put
/// around it must repeat to stay inside the quote.
fn quote_prefix(line: &str) -> &str {
    let n = line
        .bytes()
        .take_while(|b| matches!(b, b'>' | b' ' | b'\t'))
        .count();
    let p = line.get(..n).unwrap_or("");
    if p.contains('>') {
        p
    } else {
        ""
    }
}

impl Editor {
    /// Replace the selection with `text`, then select `pick` (offsets in
    /// `text`). In a table cell it is a Cell Edit, which may write the
    /// text escaped: the selection moves with it. One undo step.
    fn insert_inline(&mut self, text: &str, pick: Range<usize>) -> bool {
        if self.locked() {
            return false;
        }
        self.end_composition();
        let Some(landed) = self.splice(self.sel(), text, true) else {
            return false;
        };
        self.buffer.commit_group();
        // The end of `text` is the end of what landed, which escaping may
        // have made longer.
        let at = |o: usize| {
            if o >= text.len() {
                landed.end
            } else {
                (landed.start + o).min(landed.end)
            }
        };
        let (anchor, caret) = (at(pick.start), at(pick.end));
        if self.buffer.is_caret_boundary(anchor) && self.buffer.is_caret_boundary(caret) {
            self.anchor = anchor;
            self.caret = caret;
        }
        true
    }

    /// `[text](url)` in place of the selection, the caret after it. With
    /// no text, the destination is the text; with no destination, the
    /// caret goes between its parentheses.
    pub(crate) fn insert_link(&mut self, text: &str, url: &str) -> bool {
        let dest = destination(url);
        let text = if text.is_empty() { url.trim() } else { text };
        let link = format!("[{text}]({dest})");
        let end = if dest.is_empty() {
            link.len() - 1
        } else {
            link.len()
        };
        self.insert_inline(&link, end..end)
    }

    /// `![alt](path)` in place of the selection, the caret after it.
    pub(crate) fn insert_image(&mut self, alt: &str, path: &str) -> bool {
        let image = format!("![{alt}]({})", destination(path));
        let end = image.len();
        self.insert_inline(&image, end..end)
    }

    /// `$…$` around the selection, or `$$` with the caret between.
    pub(crate) fn insert_inline_math(&mut self) -> bool {
        let sel = self.selected_text();
        let math = format!("${sel}$");
        let end = math.len() - usize::from(sel.is_empty());
        self.insert_inline(&math, end..end)
    }

    /// A `[^n]` reference after the selection, with the next free `n`,
    /// and its `[^n]: ` definition at the end of the Document, after a
    /// blank line, with the caret there to write it. One undo step.
    pub(crate) fn insert_footnote(&mut self) -> bool {
        if self.locked() {
            return false;
        }
        self.end_composition();
        let n = next_footnote(&self.buffer.text());
        let eol = self.buffer.line_ending().as_str();
        let at = self.sel().end;
        // The definition first: it is after the reference, so the
        // reference's offset still holds.
        let len = self.buffer.len_bytes();
        let last = self.buffer.len_lines().saturating_sub(1);
        // The last line holds text once the reference is in: then the
        // definition needs a line break and a blank line before it.
        let last_has_text = !self.buffer.line_text(last).is_empty() || at == len;
        let blank_before = last == 0
            || self
                .buffer
                .line_text(last.saturating_sub(1))
                .trim()
                .is_empty();
        let lead = match (last_has_text, blank_before) {
            (true, _) => eol.repeat(2),
            (false, true) => String::new(),
            (false, false) => eol.to_string(),
        };
        let def = format!("{lead}[^{n}]: ");
        if self.replace_raw(len..len, &def, true).is_none() {
            return false;
        }
        let reference = format!("[^{n}]");
        self.caret = at;
        self.anchor = at;
        if self.splice(at..at, &reference, false).is_none() {
            // Nothing half-done is left behind.
            self.buffer.commit_group();
            self.undo();
            return false;
        }
        self.buffer.commit_group();
        let end = self.buffer.len_bytes();
        self.move_to(end, false, false);
        true
    }

    /// Wrap the lines the selection touches in `open` and `close` lines,
    /// in the quote they are in. Only the two lines are inserted; the
    /// lines keep their bytes and stay selected. One undo step. False
    /// with no selection, or one in a table (a fence would break it).
    fn wrap_lines(&mut self, open: &str, close: &str) -> bool {
        let sel = self.sel();
        if sel.is_empty()
            || self.cell_cursor().is_some()
            || self.table_span_around(sel.start).is_some()
            || self.table_span_around(sel.end).is_some()
        {
            return false;
        }
        let first = self.buffer.line_of(sel.start);
        let mut last = self.buffer.line_of(sel.end);
        // A selection ending at a line's start leaves that line out.
        if last > first && self.buffer.line_start(last) == sel.end {
            last -= 1;
        }
        let eol = self.buffer.line_ending().as_str();
        let prefix = quote_prefix(&self.buffer.line_text(first)).to_string();
        let start = self.buffer.line_start(first);
        let end = self.buffer.line_end(last);
        let head = format!("{prefix}{open}{eol}");
        let tail = format!("{eol}{prefix}{close}");
        if self.replace_raw(end..end, &tail, true).is_none() {
            return false;
        }
        if self.replace_raw(start..start, &head, false).is_none() {
            self.buffer.commit_group();
            self.undo();
            return false;
        }
        self.buffer.commit_group();
        self.move_to(start + head.len(), false, false);
        self.move_to(end + head.len(), true, false);
        true
    }

    /// `block` on its own block at the caret, the caret then `caret`
    /// bytes into it. One undo step.
    fn insert_block_at(&mut self, block: &str, caret: usize) -> bool {
        if self.locked() {
            return false;
        }
        self.end_composition();
        let Some(start) = self.insert_block(block, true) else {
            return false;
        };
        self.buffer.commit_group();
        let to = start + caret;
        if self.buffer.is_caret_boundary(to) {
            self.move_to(to, false, false);
        }
        true
    }

    /// A fenced code block for `lang`: around the selected lines, or an
    /// empty one on its own block with the caret inside.
    pub(crate) fn insert_code_block(&mut self, lang: &str) -> bool {
        if self.locked() {
            return false;
        }
        self.end_composition();
        let info = info_string(lang);
        let sel = self.sel();
        let lines = if sel.is_empty() {
            String::new()
        } else {
            let first = self.buffer.line_start(self.buffer.line_of(sel.start));
            let last = self.buffer.line_end(self.buffer.line_of(sel.end));
            self.buffer.slice(first..last).unwrap_or_default()
        };
        let fence = fence_for(&lines);
        if self.wrap_lines(&format!("{fence}{info}"), &fence) {
            return true;
        }
        let eol = self.buffer.line_ending().as_str();
        let open = format!("{fence}{info}{eol}");
        self.insert_block_at(&format!("{open}{eol}{fence}"), open.len())
    }

    /// `$$` lines around the selected lines, or an empty math block on
    /// its own block with the caret inside.
    pub(crate) fn insert_math_block(&mut self) -> bool {
        if self.locked() {
            return false;
        }
        self.end_composition();
        if self.wrap_lines("$$", "$$") {
            return true;
        }
        let eol = self.buffer.line_ending().as_str();
        let open = format!("$${eol}");
        self.insert_block_at(&format!("{open}{eol}$$"), open.len())
    }

    /// A thematic break (`---`) on its own block, the caret after it.
    /// It never follows a paragraph line directly, which would make that
    /// line a setext heading.
    pub(crate) fn insert_rule(&mut self) -> bool {
        if !self.insert_block_at("---", 3) {
            return false;
        }
        // Onto the line after the rule, if there is one.
        let line = self.buffer.line_of(self.caret);
        if line + 1 < self.buffer.len_lines() {
            let to = self.buffer.line_start(line + 1);
            self.move_to(to, false, false);
        }
        true
    }

    /// Ask for a link's text (the selection, to start with) and
    /// destination, then insert it.
    pub(crate) fn open_link_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected_text();
        self.open_insert_dialog(
            "Insert Link",
            ("Text", "Link text", selected),
            ("URL", "https://example.com", String::new()),
            false,
            |e, text, url| e.insert_link(text, url),
            window,
            cx,
        );
    }

    /// Ask for an image's alt text and path or URL (with a file picker),
    /// then insert it.
    pub(crate) fn open_image_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected_text();
        self.open_insert_dialog(
            "Insert Image",
            ("Alt text", "Describe the image", selected),
            ("Path or URL", "images/picture.png", String::new()),
            true,
            |e, alt, path| e.insert_image(alt, path),
            window,
            cx,
        );
    }

    /// A dialog with two text fields; OK runs `done` with their values on
    /// this Editor. `browse` adds a file picker that fills the second
    /// field, relative to the Document's folder when it can.
    #[allow(clippy::too_many_arguments)]
    fn open_insert_dialog(
        &mut self,
        title: &'static str,
        first: (&'static str, &'static str, String),
        second: (&'static str, &'static str, String),
        browse: bool,
        done: fn(&mut Editor, &str, &str) -> bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked() {
            return;
        }
        let field = |(label, hint, value): (&'static str, &'static str, String),
                     window: &mut Window,
                     cx: &mut Context<Self>| {
            let state = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
            if !value.is_empty() && !value.contains(['\n', '\r']) {
                state.update(cx, |s, cx| {
                    s.set_value(SharedString::from(value), window, cx)
                });
            }
            (label, state)
        };
        let (a, b) = (field(first, window, cx), field(second, window, cx));
        // The second field gets the keyboard: the first is often filled
        // from the selection.
        let focus_first = std::cell::Cell::new(true);
        let me = cx.entity().downgrade();
        let dir = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        window.open_dialog(cx, move |dialog, window, cx| {
            if focus_first.replace(false) {
                b.1.focus_handle(cx).focus(window, cx);
            }
            let row = |(label, state): &(&'static str, Entity<InputState>)| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(12.)).child(*label))
                    .child(Input::new(state).aria_label(*label))
            };
            let mut second = div()
                .flex()
                .gap_2()
                .items_end()
                .child(div().flex_1().child(row(&b)));
            if browse {
                let (state, dir) = (b.1.clone(), dir.clone());
                second = second.child(Button::new("browse").label("Browse…").on_click(
                    move |_, window, cx| {
                        let state = state.clone();
                        let dir = dir.clone();
                        let chosen = cx.prompt_for_paths(PathPromptOptions {
                            files: true,
                            directories: false,
                            multiple: false,
                            prompt: Some("Insert".into()),
                        });
                        window
                            .spawn(cx, async move |cx| {
                                let Ok(Ok(Some(paths))) = chosen.await else {
                                    return;
                                };
                                let Some(p) = paths.first() else { return };
                                let shown = dir
                                    .as_deref()
                                    .and_then(|d| p.strip_prefix(d).ok())
                                    .unwrap_or(p)
                                    .to_string_lossy()
                                    .replace('\\', "/");
                                let _ = cx.update(|window, cx| {
                                    state.update(cx, |s, cx| {
                                        s.set_value(SharedString::from(shown), window, cx)
                                    });
                                });
                            })
                            .detach();
                    },
                ));
            }
            let (a2, b2, me) = (a.1.clone(), b.1.clone(), me.clone());
            dialog
                .title(title)
                .w(px(420.))
                .child(div().flex().flex_col().gap_3().child(row(&a)).child(second))
                .button_props(
                    gpui_kit::component::dialog::DialogButtonProps::default()
                        .ok_text("Insert")
                        .show_cancel(true),
                )
                .on_ok(move |_, window, cx| {
                    let (x, y) = (a2.read(cx).value(), b2.read(cx).value());
                    let _ = me.update(cx, |e, cx| {
                        done(e, &x, &y);
                        window.focus(&e.focus, cx);
                        cx.notify();
                    });
                    true
                })
        });
    }
}

/// The language list of the code block button: (label, info string).
pub(crate) fn language_choices() -> impl Iterator<Item = (&'static str, &'static str)> {
    std::iter::once(("Plain text", "")).chain(LANGUAGES.iter().map(|l| (*l, *l)))
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::{destination, fence_for, info_string, next_footnote};
    use crate::Editor;
    use gpui_kit::{TestAppContext, WindowHandle};
    use markaround_text::Buffer;

    fn editor(cx: &mut TestAppContext, text: &str) -> WindowHandle<Editor> {
        let text = text.to_string();
        cx.add_window(move |_, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(text.as_bytes()).unwrap();
            e.live.reset();
            e
        })
    }

    /// Run `f` on `src` with the selection at `sel`, and check what it
    /// gives, what is selected after, that it only inserted (every byte
    /// of `src` is kept, in order) and that one undo restores the file.
    fn check(
        cx: &mut TestAppContext,
        src: &str,
        sel: (usize, usize),
        f: impl FnOnce(&mut Editor) -> bool,
        want: &str,
        selected: (usize, usize),
    ) {
        let w = editor(cx, src);
        w.update(cx, |e, _, _| {
            e.anchor = sel.0;
            e.caret = sel.1;
            assert!(f(e), "{src:?}");
            let got = e.buffer.text();
            assert_eq!(got, want, "{src:?}");
            assert_eq!((e.anchor, e.caret), selected, "selection in {got:?}");
            // Only inserted: the old text is a subsequence of the new.
            let mut rest = got.as_str();
            for c in src.chars() {
                let i = rest.find(c).unwrap_or_else(|| panic!("{c:?} dropped"));
                rest = &rest[i + c.len_utf8()..];
            }
            e.insert("!", false);
            e.undo();
            assert_eq!(e.buffer.text(), want, "typing after is its own step");
            e.undo();
            assert_eq!(e.buffer.save_bytes(), src.as_bytes(), "one undo step");
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
    }

    #[test]
    fn destinations_that_need_brackets_get_them() {
        assert_eq!(destination(" https://e.com/a_(b) "), "https://e.com/a_(b)");
        assert_eq!(destination("my pic.png"), "<my pic.png>");
        assert_eq!(destination("a)b"), "<a)b>");
        assert_eq!(destination("a<b"), "<a\\<b>");
        assert_eq!(destination(""), "");
    }

    #[test]
    fn fences_outrun_the_backticks_inside() {
        assert_eq!(fence_for("plain"), "```");
        assert_eq!(fence_for("a ``` b `` c"), "````");
        assert_eq!(fence_for("`````"), "``````");
        assert_eq!(info_string(" rust extra"), "rust");
        assert_eq!(info_string("c`s"), "cs");
    }

    #[test]
    fn footnotes_take_the_next_free_number() {
        assert_eq!(next_footnote("none"), 1);
        assert_eq!(
            next_footnote("a[^1] b[^7]\n\n[^1]: x\n[^note]: y\n[^3]: z"),
            8
        );
        assert_eq!(next_footnote("[^]"), 1);
        assert_eq!(next_footnote("[^2"), 1);
    }

    #[gpui_kit::test]
    fn links_and_images_wrap_or_replace_the_selection(cx: &mut TestAppContext) {
        check(
            cx,
            "see here\r\n",
            (4, 8),
            |e| e.insert_link("here", "https://e.com"),
            "see [here](https://e.com)\r\n",
            (25, 25),
        );
        // No text: the URL is the text. No URL: the caret in the parens.
        check(
            cx,
            "a\n",
            (1, 1),
            |e| e.insert_link("", "https://e.com"),
            "a[https://e.com](https://e.com)\n",
            (31, 31),
        );
        check(
            cx,
            "a\n",
            (1, 1),
            |e| e.insert_link("t", ""),
            "a[t]()\n",
            (5, 5),
        );
        check(
            cx,
            "x\n",
            (0, 1),
            |e| e.insert_image("x", "my pic.png"),
            "![x](<my pic.png>)\n",
            (18, 18),
        );
    }

    #[gpui_kit::test]
    fn inline_math_wraps_the_selection(cx: &mut TestAppContext) {
        check(
            cx,
            "a x+1 b\n",
            (2, 5),
            |e| e.insert_inline_math(),
            "a $x+1$ b\n",
            (7, 7),
        );
        check(
            cx,
            "a\n",
            (1, 1),
            |e| e.insert_inline_math(),
            "a$$\n",
            (2, 2),
        );
    }

    #[gpui_kit::test]
    fn footnotes_append_their_definition(cx: &mut TestAppContext) {
        let src = "Text[^1] here\r\n\r\n[^1]: one\r\n";
        let want = "Text[^1] here[^2]\r\n\r\n[^1]: one\r\n\r\n[^2]: ";
        check(
            cx,
            src,
            (13, 13),
            |e| e.insert_footnote(),
            want,
            (want.len(), want.len()),
        );
        // No final line break; and after a blank last line.
        let want = "ab[^1]\n\n[^1]: ";
        check(
            cx,
            "ab",
            (2, 2),
            |e| e.insert_footnote(),
            want,
            (want.len(), want.len()),
        );
        let want = "a[^1]b\n\n[^1]: ";
        check(
            cx,
            "ab\n\n",
            (0, 1),
            |e| e.insert_footnote(),
            want,
            (want.len(), want.len()),
        );
    }

    #[gpui_kit::test]
    fn code_blocks_wrap_the_selected_lines(cx: &mut TestAppContext) {
        let src = "para\r\n\r\none ``` two\r\nthree\r\n\r\nend\r\n";
        let want = "para\r\n\r\n````rust\r\none ``` two\r\nthree\r\n````\r\n\r\nend\r\n";
        let (a, b) = (src.find("ne").unwrap(), src.find("ree").unwrap());
        let inner = want.find("one").unwrap();
        check(
            cx,
            src,
            (a, b),
            |e| e.insert_code_block("rust"),
            want,
            (inner, inner + "one ``` two\r\nthree".len()),
        );
        // Inside a quote, the fences are quoted too.
        let src = "> a\n> b\n";
        check(
            cx,
            src,
            (2, 7),
            |e| e.insert_code_block(""),
            "> ```\n> a\n> b\n> ```\n",
            (6, 13),
        );
        // A selection ending at a line's start leaves that line out.
        check(
            cx,
            "a\nb\n",
            (0, 2),
            |e| e.insert_math_block(),
            "$$\na\n$$\nb\n",
            (3, 4),
        );
    }

    #[gpui_kit::test]
    fn empty_blocks_go_on_their_own_block(cx: &mut TestAppContext) {
        let src = "para\r\nmore\r\n";
        let want = "para\r\nmore\r\n\r\n```py\r\n\r\n```\r\n";
        let inside = want.find("py").unwrap() + 4;
        check(
            cx,
            src,
            (2, 2),
            |e| e.insert_code_block("py"),
            want,
            (inside, inside),
        );
        let want = "para\r\nmore\r\n\r\n$$\r\n\r\n$$\r\n";
        let inside = want.find("$$").unwrap() + 4;
        check(
            cx,
            src,
            (2, 2),
            |e| e.insert_math_block(),
            want,
            (inside, inside),
        );
        // A rule after a paragraph is never its setext underline.
        let want = "para\r\nmore\r\n\r\n---\r\n";
        check(
            cx,
            src,
            (2, 2),
            |e| e.insert_rule(),
            want,
            (want.len(), want.len()),
        );
        let src = "a\n\nb\n";
        let want = "a\n\n---\n\nb\n";
        check(cx, src, (0, 0), |e| e.insert_rule(), want, (7, 7));
        // On a blank line, the block takes its place.
        check(
            cx,
            "a\n\n\nb\n",
            (2, 2),
            |e| e.insert_rule(),
            "a\n\n---\n\nb\n",
            (7, 7),
        );
    }

    #[gpui_kit::test]
    fn a_code_block_in_a_table_goes_after_it(cx: &mut TestAppContext) {
        let src = "| a | b |\n|---|---|\n| 1 | 2 |\n";
        let p = src.find('1').unwrap();
        let want = format!("{}\n\n```\n\n```\n", src.trim_end());
        let inside = src.len() + 5;
        check(
            cx,
            src,
            (p, p + 1),
            |e| e.insert_code_block(""),
            &want,
            (inside, inside),
        );
    }

    #[gpui_kit::test]
    fn inline_inserts_in_a_cell_are_cell_edits(cx: &mut TestAppContext) {
        let src = "| a | b |\n|---|---|\n| 1 | 2 |\n";
        let w = editor(cx, src);
        w.update(cx, |e, _, _| {
            let p = src.find('1').unwrap() + 1;
            e.move_to(p, false, false);
            assert!(e.cell_cursor().is_some());
            assert!(e.insert_link("x|y", "https://e.com"));
            // The pipe is escaped, so the row keeps its two cells.
            let t = e.buffer.text();
            assert!(t.contains("1[x\\|y](https://e.com)"), "{t}");
            assert_eq!(&t[e.caret - 1..e.caret], ")");
            e.undo();
            assert_eq!(e.buffer.text(), src);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn inserts_are_refused_while_locked(cx: &mut TestAppContext) {
        let w = editor(cx, "a\n");
        w.update(cx, |e, _, _| {
            e.toggle_reading_mode();
            assert!(!e.insert_link("t", "u"));
            assert!(!e.insert_image("t", "u"));
            assert!(!e.insert_inline_math());
            assert!(!e.insert_footnote());
            assert!(!e.insert_code_block("rust"));
            assert!(!e.insert_math_block());
            assert!(!e.insert_rule());
            assert_eq!(e.buffer.text(), "a\n");
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
    }
}
