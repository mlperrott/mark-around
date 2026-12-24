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
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogClose, DialogFooter};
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
    "diff",
    "dockerfile",
    "go",
    "html",
    "java",
    "javascript",
    "json",
    "kotlin",
    "lua",
    "make",
    "markdown",
    "php",
    "python",
    "ruby",
    "rust",
    "sql",
    "swift",
    "toml",
    "tsx",
    "typescript",
    "xml",
    "yaml",
];

/// The diagram button's types, the commonest first: a name, and a small
/// Diagram to start from.
pub(crate) const DIAGRAMS: &[(&str, &str)] = &[
    (
        "Flowchart",
        "flowchart TD\n    A[Start] --> B{Ready?}\n    B -->|Yes| C[Go]\n    B -->|No| A",
    ),
    (
        "Sequence",
        "sequenceDiagram\n    participant A as Alice\n    participant B as Bob\n    A->>B: Hello\n    B-->>A: Hi",
    ),
    (
        "Class",
        "classDiagram\n    class Animal {\n        +String name\n        +speak()\n    }\n    Animal <|-- Dog",
    ),
    (
        "State",
        "stateDiagram-v2\n    [*] --> Idle\n    Idle --> Running: start\n    Running --> Idle: stop\n    Running --> [*]",
    ),
    (
        "Entity Relationship",
        "erDiagram\n    CUSTOMER ||--o{ ORDER : places\n    ORDER ||--|{ ITEM : contains",
    ),
    (
        "Gantt",
        "gantt\n    title Plan\n    dateFormat YYYY-MM-DD\n    section Work\n    Design :a, 2026-01-05, 5d\n    Build :after a, 10d",
    ),
    ("Pie", "pie title Pets\n    \"Dogs\" : 5\n    \"Cats\" : 3"),
    (
        "Mind Map",
        "mindmap\n    root((Idea))\n        First\n            Detail\n        Second",
    ),
    (
        "Timeline",
        "timeline\n    title History\n    2024 : Idea\n    2025 : First version\n    2026 : Release",
    ),
    (
        "Git Graph",
        "gitGraph\n    commit\n    branch feature\n    commit\n    checkout main\n    merge feature",
    ),
];

/// A link or image destination as written, so it reads back as `url`:
/// bare when it can be, else in `<…>`. A bare one can't hold spaces,
/// angle brackets or unbalanced parentheses, and its backslashes may
/// escape what follows them; inside `<…>`, a backslash, `<` and `>` are
/// written escaped.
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
    if balanced
        && !url.contains(|c: char| c.is_whitespace() || c.is_control() || "<>\\".contains(c))
    {
        return url;
    }
    let mut out = String::with_capacity(url.len() + 2);
    out.push('<');
    for c in url.chars() {
        if matches!(c, '\\' | '<' | '>') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('>');
    out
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
/// (`[^3]` or `[^3]:`), so a new footnote never reuses one; past the
/// largest `u64`, the smallest free positive number.
pub(crate) fn next_footnote(text: &str) -> u64 {
    let mut used = std::collections::BTreeSet::new();
    let mut rest = text;
    while let Some(i) = rest.find("[^") {
        rest = rest.get(i + 2..).unwrap_or("");
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && rest.as_bytes().get(digits) == Some(&b']') {
            if let Some(n) = rest.get(..digits).and_then(|d| d.parse::<u64>().ok()) {
                used.insert(n);
            }
        }
    }
    let after_max = used.last().map_or(Some(1), |m| m.checked_add(1));
    // Fewer labels than numbers: one of 1..=len+1 is free.
    after_max.unwrap_or_else(|| (1..).find(|n| !used.contains(n)).unwrap_or(1))
}

/// The blockquote markers a line starts with (`> > `), which a fence put
/// around it must repeat to stay inside the quote. At most one space
/// follows the last `>`: more would make the fence indented code.
fn quote_prefix(line: &str) -> String {
    let n = line
        .bytes()
        .take_while(|b| matches!(b, b'>' | b' ' | b'\t'))
        .count();
    let p = line.get(..n).unwrap_or("");
    match p.rfind('>') {
        Some(i) => {
            let space = if i + 1 < p.len() { " " } else { "" };
            format!("{}{space}", p.get(..=i).unwrap_or(""))
        }
        None => String::new(),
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
        // Offsets in `text` map into what landed, which a Cell Edit may
        // have written escaped (`|` as `\|`); its end is the end of it.
        let written = self.buffer.slice(landed.clone()).unwrap_or_default();
        let at = |o: usize| {
            if o >= text.len() {
                landed.end
            } else {
                landed.start + crate::ime::written_offset(text, &written, o)
            }
        };
        let (anchor, caret) = (at(pick.start), at(pick.end));
        if self.buffer.is_caret_boundary(anchor) && self.buffer.is_caret_boundary(caret) {
            self.view.anchor = anchor;
            self.view.caret = caret;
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

    /// Make several edits as one undo step: `edits` returns whether they
    /// all were made. The journal is written once, after the last. If one
    /// fails, those already made are reverted and dropped, as if never
    /// made (nothing is left to redo), and the selection is restored.
    pub(crate) fn edit_together(&mut self, edits: impl FnOnce(&mut Self) -> bool) -> bool {
        self.buffer.commit_group();
        let (anchor, caret) = (self.view.anchor, self.view.caret);
        self.journal_held = true;
        let done = edits(self);
        self.journal_held = false;
        if done {
            self.buffer.commit_group();
            self.sync_journal();
            return true;
        }
        if let Some(undone) = self.buffer.cancel_open_group() {
            // As a cancelled composition is (`ime.rs`).
            self.text_changed(undone.change);
            self.after_edit();
        }
        self.view.anchor = anchor;
        self.view.caret = caret;
        false
    }

    /// A `[^n]` reference after the selection, with the next free `n`,
    /// and its `[^n]: ` definition at the end of the Document, after a
    /// blank line, with the caret there to write it. One undo step.
    /// Refused on a table's delimiter row, which holds no cell.
    pub(crate) fn insert_footnote(&mut self) -> bool {
        if self.locked() {
            return false;
        }
        self.end_composition();
        let at = self.sel().end;
        if self.in_delimiter_row(at) {
            return false;
        }
        let n = next_footnote(&self.buffer.text());
        let eol = self.buffer.line_ending().as_str();
        let reference = format!("[^{n}]");
        let done = self.edit_together(|e| {
            // The reference first, at the caret as it is: in a row without
            // a closing pipe, the cell it names may need the caret's cell
            // hint, which any edit drops.
            e.view.caret = at;
            e.view.anchor = at;
            if e.splice(at..at, &reference, true).is_none() {
                return false;
            }
            // Then the definition, after a blank line.
            let len = e.buffer.len_bytes();
            let last = e.buffer.len_lines().saturating_sub(1);
            let lead = if !e.buffer.line_text(last).is_empty() {
                eol.repeat(2)
            } else if last == 0 || e.buffer.line_text(last - 1).trim().is_empty() {
                String::new()
            } else {
                eol.to_string()
            };
            e.replace_raw(len..len, &format!("{lead}[^{n}]: "), false)
                .is_some()
        });
        if done {
            let end = self.buffer.len_bytes();
            self.move_to(end, false, false);
        }
        done
    }

    /// The lines the selection touches: a selection ending at a line's
    /// start leaves that line out.
    fn selected_lines(&self) -> (usize, usize) {
        let sel = self.sel();
        let first = self.buffer.line_of(sel.start);
        let mut last = self.buffer.line_of(sel.end);
        if last > first && self.buffer.line_start(last) == sel.end {
            last -= 1;
        }
        (first, last)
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
        let (first, last) = self.selected_lines();
        let eol = self.buffer.line_ending().as_str();
        let prefix = quote_prefix(&self.buffer.line_text(first));
        let start = self.buffer.line_start(first);
        let end = self.buffer.line_end(last);
        let head = format!("{prefix}{open}{eol}");
        let tail = format!("{eol}{prefix}{close}");
        let done = self.edit_together(|e| {
            e.replace_raw(end..end, &tail, true).is_some()
                && e.replace_raw(start..start, &head, false).is_some()
        });
        if done {
            self.move_to(start + head.len(), false, false);
            self.move_to(end + head.len(), true, false);
        }
        done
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
        let lines = if self.sel().is_empty() {
            String::new()
        } else {
            let (first, last) = self.selected_lines();
            let (a, b) = (self.buffer.line_start(first), self.buffer.line_end(last));
            self.buffer.slice(a..b).unwrap_or_default()
        };
        let fence = fence_for(&lines);
        if self.wrap_lines(&format!("{fence}{info}"), &fence) {
            return true;
        }
        // An empty block holds no backticks.
        let fence = fence_for("");
        let eol = self.buffer.line_ending().as_str();
        let open = format!("{fence}{info}{eol}");
        self.insert_block_at(&format!("{open}{eol}{fence}"), open.len())
    }

    /// The Diagram `source` on its own block, with the caret at its start.
    pub(crate) fn insert_diagram(&mut self, source: &str) -> bool {
        if self.locked() {
            return false;
        }
        self.end_composition();
        let eol = self.buffer.line_ending().as_str();
        let fence = fence_for(source);
        let open = format!("{fence}mermaid{eol}");
        let source = source.replace('\n', eol);
        self.insert_block_at(&format!("{open}{source}{eol}{fence}"), open.len())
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
        let line = self.buffer.line_of(self.view.caret);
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
        // The dialog layer lives in gpui-kit's Root, which every app
        // window has; without it, say why nothing happened. One dialog at
        // a time.
        if window.root::<gpui_kit::base::Root>().flatten().is_none() {
            self.status.set(crate::notice::Notice::error(format!(
                "{title}: no dialog can open in this window."
            )));
            return;
        }
        if window.has_active_dialog(cx) {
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
        // Both sides canonical, so a Document opened by a relative or
        // symlinked path still gets a relative one.
        let dir = self
            .path
            .as_deref()
            .map(crate::lifecycle::canonical_path)
            .and_then(|p| p.parent().map(Path::to_path_buf));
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
                let pick = move |window: &mut Window, cx: &mut App| {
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
                            let shown = shown_path(dir.as_deref(), p);
                            let _ = cx.update(|window, cx| {
                                state.update(cx, |s, cx| {
                                    s.set_value(SharedString::from(shown), window, cx)
                                });
                            });
                        })
                        .detach();
                };
                second = second.child(
                    crate::dialog_keys::buttons().child(
                        Button::new("browse")
                            .label("Browse…")
                            .on_click(move |_, window, cx| pick(window, cx)),
                    ),
                );
            }
            let (a2, b2, me) = (a.1.clone(), b.1.clone(), me.clone());
            let insert = move |window: &mut Window, cx: &mut App| {
                let (x, y) = (a2.read(cx).value(), b2.read(cx).value());
                let _ = me.update(cx, |e, cx| {
                    done(e, &x, &y);
                    window.focus(&e.view.focus, cx);
                    cx.notify();
                });
            };
            let on_enter = insert.clone();
            let (a3, b3) = (a.1.clone(), b.1.clone());
            dialog
                .title(title)
                .w(px(420.))
                .child(
                    // The Edit menu works in the fields (macOS).
                    crate::edit::forward_to_text_fields(div())
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(row(&a))
                        .child(second),
                )
                // A plain Dialog draws no buttons of its own.
                .footer(
                    DialogFooter::new()
                        // Both fill their box: a fixed one keeps them
                        // button-sized at the end of the row.
                        .child(
                            crate::dialog_keys::buttons()
                                .w(px(88.))
                                .child(DialogClose::new().trigger(|b| b.label("Cancel"))),
                        )
                        .child(
                            // Not by the dialog's Confirm: that goes to what
                            // has the keyboard, which a click on the button
                            // does not move.
                            crate::dialog_keys::buttons().w(px(88.)).child(
                                Button::new("insert").label("Insert").primary().on_click(
                                    move |_, window, cx| {
                                        window.close_dialog(cx);
                                        insert(window, cx);
                                    },
                                ),
                            ),
                        ),
                )
                // Enter off those buttons: in a field it inserts, on the
                // dialog's own × it only closes.
                .on_ok(move |_, window, cx| {
                    let in_field = [&a3, &b3]
                        .iter()
                        .any(|f| f.focus_handle(cx).is_focused(window));
                    if in_field {
                        on_enter(window, cx);
                    }
                    true
                })
        });
    }
}

/// How the image dialog shows chosen file `p`: relative to `dir`, the
/// Document's folder, when it is inside it, with `/` separators.
fn shown_path(dir: Option<&Path>, p: &Path) -> String {
    let p = crate::lifecycle::canonical_path(p);
    dir.and_then(|d| p.strip_prefix(d).ok())
        .unwrap_or(&p)
        .to_string_lossy()
        .replace('\\', "/")
}

/// The language list of the code block button: (label, info string).
pub(crate) fn language_choices() -> impl Iterator<Item = (&'static str, &'static str)> {
    std::iter::once(("Plain text", "")).chain(LANGUAGES.iter().map(|l| (*l, *l)))
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::{destination, fence_for, info_string, next_footnote, quote_prefix};
    use crate::test_support::{dialog_open, editor, press, tab_to};
    use crate::Editor;
    use gpui_kit::TestAppContext;
    use markaround_text::Buffer;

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
            e.view.anchor = sel.0;
            e.view.caret = sel.1;
            assert!(f(e), "{src:?}");
            let got = e.buffer.text();
            assert_eq!(got, want, "{src:?}");
            assert_eq!(
                (e.view.anchor, e.view.caret),
                selected,
                "selection in {got:?}"
            );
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

    /// Every language MarkAround highlights can be chosen; Diagrams have
    /// their own button.
    #[test]
    fn every_highlighted_language_is_offered() {
        use markaround_highlight::Lang;
        let offered: Vec<_> = super::LANGUAGES
            .iter()
            .filter_map(|l| Lang::from_info(l))
            .collect();
        for lang in Lang::ALL {
            assert_eq!(offered.contains(&lang), lang != Lang::Mermaid, "{lang:?}");
        }
    }

    #[test]
    fn destinations_that_need_brackets_get_them() {
        assert_eq!(destination(" https://e.com/a_(b) "), "https://e.com/a_(b)");
        assert_eq!(destination("my pic.png"), "<my pic.png>");
        assert_eq!(destination("a)b"), "<a)b>");
        assert_eq!(destination("a<b"), "<a\\<b>");
        assert_eq!(destination(""), "");
    }

    /// The URL pulldown-cmark reads from `[x](dest)`.
    fn read_url(dest: &str) -> Option<String> {
        use pulldown_cmark::{Event, Parser, Tag};
        let md = format!("[x]({dest})");
        Parser::new(&md).find_map(|e| match e {
            Event::Start(Tag::Link { dest_url, .. }) => Some(dest_url.to_string()),
            _ => None,
        })
    }

    #[test]
    fn destinations_read_back_as_written() {
        for url in [
            "https://e.com/a_(b)",
            "my pic.png",
            "a)b",
            "a(b",
            "a<b",
            "a>b",
            "foo bar\\",
            "foo\\",
            "a\\<b",
            "a(\\)",
            "a\\(b",
            "C:\\dir\\pic.png",
            "<a>",
            "x\\\\y",
        ] {
            let dest = destination(url);
            assert_eq!(read_url(&dest).as_deref(), Some(url), "{url:?} as {dest:?}");
        }
    }

    #[test]
    fn quote_prefixes_keep_one_space() {
        assert_eq!(quote_prefix("> a"), "> ");
        assert_eq!(quote_prefix(">a"), ">");
        assert_eq!(quote_prefix(">     code"), "> ");
        assert_eq!(quote_prefix("> > b"), "> > ");
        assert_eq!(quote_prefix(">\tb"), "> ");
        assert_eq!(quote_prefix("   a"), "");
    }

    #[cfg(unix)]
    #[test]
    fn a_chosen_image_is_relative_through_symlinks() {
        let real = tempfile::tempdir().unwrap();
        let outer = tempfile::tempdir().unwrap();
        std::fs::create_dir(real.path().join("img")).unwrap();
        std::fs::write(real.path().join("img/p.png"), b"").unwrap();
        let link = outer.path().join("docs");
        std::os::unix::fs::symlink(real.path(), &link).unwrap();
        // The Document opened by its symlinked path; the picker gives the
        // real one, or the reverse.
        let dir = crate::lifecycle::canonical_path(&link.join("doc.md"));
        let dir = dir.parent();
        assert_eq!(
            super::shown_path(dir, &real.path().join("img/p.png")),
            "img/p.png"
        );
        assert_eq!(super::shown_path(dir, &link.join("img/p.png")), "img/p.png");
        let elsewhere = outer.path().join("x.png");
        std::fs::write(&elsewhere, b"").unwrap();
        assert!(super::shown_path(dir, &elsewhere).starts_with('/'));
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
        // Past the largest number: the smallest free one.
        assert_eq!(next_footnote("[^18446744073709551615]"), 1);
        assert_eq!(next_footnote("[^1] [^3] [^18446744073709551615]"), 2);
        // Too long for a number: a label of its own, which no number is.
        assert_eq!(next_footnote("[^99999999999999999999999]"), 1);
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
        // On the blank line before the end, the reference makes it text:
        // the definition still gets a blank line before it.
        for (src, at, want) in [
            ("a\n\n", 2, "a\n[^1]\n\n[^1]: "),
            ("\n", 0, "[^1]\n\n[^1]: "),
            ("a\r\n\r\n", 3, "a\r\n[^1]\r\n\r\n[^1]: "),
            ("\r\n", 0, "[^1]\r\n\r\n[^1]: "),
            ("a\n\n\n", 2, "a\n[^1]\n\n[^1]: "),
        ] {
            check(
                cx,
                src,
                (at, at),
                |e| e.insert_footnote(),
                want,
                (want.len(), want.len()),
            );
        }
    }

    #[gpui_kit::test]
    fn a_footnote_in_a_missing_cell_goes_in_that_cell(cx: &mut TestAppContext) {
        let doc = "| a | b | c |\n|---|---|---|\n| 1\n\nend\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            let p = doc.find("| 1").unwrap() + 3;
            e.move_to(p, false, false);
            assert!(e.cell_tab(false));
            assert!(e.cell_tab(false));
            assert!(e.insert_footnote());
            let t = e.buffer.text();
            assert_eq!(
                t,
                "| a | b | c |\n|---|---|---|\n| 1|| [^1] \n\nend\n\n[^1]: "
            );
            e.undo();
            assert_eq!(e.buffer.text(), doc);
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn no_footnote_goes_in_a_delimiter_row(cx: &mut TestAppContext) {
        let doc = "| a | b |\n|---|---|\n| 1 | 2 |\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            // From the header into the delimiter row: the table shows raw.
            e.view.anchor = 2;
            e.view.caret = doc.find("---").unwrap() + 1;
            assert!(!e.insert_footnote());
            assert_eq!(e.buffer.text(), doc);
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn edits_made_together_are_dropped_together(cx: &mut TestAppContext) {
        let w = editor(cx, "abc\n");
        w.update(cx, |e, _, _| {
            e.view.anchor = 1;
            e.view.caret = 2;
            let made = e.edit_together(|e| {
                assert!(e.replace_raw(0..0, "x", true).is_some());
                false
            });
            assert!(!made);
            assert_eq!(e.buffer.text(), "abc\n");
            assert!(!e.buffer.is_dirty());
            assert_eq!((e.view.anchor, e.view.caret), (1, 2));
            // Nothing half-done to redo, nor to undo.
            e.redo();
            assert_eq!(e.buffer.text(), "abc\n");
            e.undo();
            assert_eq!(e.buffer.text(), "abc\n");
            // And the journal waits for the last edit.
            assert!(e.edit_together(|e| {
                e.replace_raw(0..0, "x", true).is_some() && {
                    assert!(e.journal_held);
                    e.replace_raw(4..4, "y", false).is_some()
                }
            }));
            assert!(!e.journal_held);
            assert_eq!(e.buffer.text(), "xabcy\n");
            e.undo();
            assert_eq!(e.buffer.text(), "abc\n", "one undo step");
        })
        .unwrap();
    }

    /// However long one of them takes: a stall is not a pause in typing.
    #[gpui_kit::test]
    fn a_stall_does_not_part_edits_made_together(cx: &mut TestAppContext) {
        let w = editor(cx, "abc\n");
        w.update(cx, |e, _, _| {
            for done in [true, false] {
                let made = e.edit_together(|e| {
                    assert!(e.replace_raw(0..0, "x", true).is_some());
                    std::thread::sleep(crate::GROUP_PAUSE + std::time::Duration::from_millis(50));
                    assert!(e.replace_raw(4..4, "y", false).is_some());
                    done
                });
                assert_eq!(made, done);
                if done {
                    assert_eq!(e.buffer.text(), "xabcy\n");
                    e.undo();
                }
                assert_eq!(e.buffer.text(), "abc\n", "done: {done}");
            }
        })
        .unwrap();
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
        // Code indented in a quote: the fences take one space after `>`.
        check(
            cx,
            ">     x\n",
            (2, 7),
            |e| e.insert_code_block(""),
            "> ```\n>     x\n> ```\n",
            (6, 13),
        );
        // A selection ending at a line's start: that line's backticks
        // don't lengthen the fence.
        check(
            cx,
            "a\n```\n",
            (0, 2),
            |e| e.insert_code_block(""),
            "```\na\n```\n```\n",
            (4, 5),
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
        // The empty block after it needs no longer fence for backticks
        // in the selected cell.
        let src = "| a ``` b | c |\n|---|---|\n| 1 | 2 |\n";
        let p = src.find('b').unwrap();
        let want = format!("{}\n\n```\n\n```\n", src.trim_end());
        check(
            cx,
            src,
            (p, p + 1),
            |e| e.insert_code_block(""),
            &want,
            (src.len() + 5, src.len() + 5),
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
            assert_eq!(&t[e.view.caret - 1..e.view.caret], ")");
            e.undo();
            assert_eq!(e.buffer.text(), src);
            // No destination: the caret between the parentheses, past
            // the escaped pipe.
            e.move_to(p, false, false);
            assert!(e.insert_link("x|y", ""));
            let t = e.buffer.text();
            assert!(t.contains("1[x\\|y]()"), "{t}");
            assert_eq!(&t[e.view.caret - 1..e.view.caret + 1], "()");
            e.undo();
            assert_eq!(e.buffer.text(), src);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_dialog_without_a_root_says_so(cx: &mut TestAppContext) {
        let w = editor(cx, "a\n");
        w.update(cx, |e, window, cx| {
            e.open_link_dialog(window, cx);
            e.open_image_dialog(window, cx);
            assert!(e.status.text().is_some_and(|s| s.contains("no dialog")));
            assert_eq!(e.buffer.text(), "a\n");
        })
        .unwrap();
    }

    /// The Insert Link dialog has Insert and Cancel buttons: Insert puts
    /// the link in, Cancel closes and changes nothing. A plain gpui-kit
    /// Dialog draws no buttons unless given a footer.
    #[gpui_kit::test]
    fn the_link_dialog_has_insert_and_cancel(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::test::TestQueryExt as _;
        use gpui_kit::{AppContext as _, Modifiers, VisualTestContext};
        cx.update(gpui_kit::init);
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let e = cx.new(|cx| {
                let mut e = Editor::open(None, cx.focus_handle());
                e.buffer = Buffer::open(b"see\n").unwrap();
                e.live.reset();
                e
            });
            *keep.borrow_mut() = Some(e.clone());
            gpui_kit::base::Root::new(e, window, cx)
        });
        let e = slot.borrow().clone().unwrap();
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        let open = |vcx: &mut VisualTestContext| {
            vcx.update(|window, cx| e.update(cx, |e, cx| e.open_link_dialog(window, cx)));
            vcx.run_until_parked();
            assert!(vcx.update(|w, cx| w.has_active_dialog(cx)));
        };
        open(&mut vcx);
        let cancel = vcx.update(|w, _| w.find_by_label("Cancel"));
        vcx.simulate_click(cancel.bounds().center(), Modifiers::none());
        vcx.run_until_parked();
        assert!(!vcx.update(|w, cx| w.has_active_dialog(cx)));
        assert_eq!(e.read_with(&vcx, |e, _| e.buffer.text()), "see\n");

        open(&mut vcx);
        // The URL field has the keyboard.
        vcx.simulate_input("https://e.com");
        let insert = vcx.update(|w, _| w.find_by_label("Insert"));
        vcx.simulate_click(insert.bounds().center(), Modifiers::none());
        vcx.run_until_parked();
        assert!(!vcx.update(|w, cx| w.has_active_dialog(cx)));
        let text = e.read_with(&vcx, |e, _| e.buffer.text());
        assert!(text.contains("](https://e.com)"), "{text:?}");
    }

    /// An Editor on `text` in a window with gpui-kit's Root, as the app's
    /// windows are, so dialogs can open.
    fn dialog_window(
        cx: &mut TestAppContext,
        text: &'static str,
    ) -> (gpui_kit::Entity<Editor>, gpui_kit::VisualTestContext) {
        use gpui_kit::AppContext as _;
        crate::ribbon::init_for_tests(cx);
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = slot.clone();
        let w = cx.add_window(move |window, cx| {
            let e = cx.new(|cx| {
                let mut e = Editor::open(None, cx.focus_handle());
                e.buffer = Buffer::open(text.as_bytes()).unwrap();
                e.live.reset();
                e
            });
            *keep.borrow_mut() = Some(e.clone());
            gpui_kit::base::Root::new(e, window, cx)
        });
        let e = slot.borrow().clone().unwrap();
        (e, gpui_kit::VisualTestContext::from_window(w.into(), cx))
    }

    /// Enter on a focused dialog button does what that button does:
    /// the dialog binds Enter to Confirm on key down, before the button
    /// sees it, so without care it would insert from Cancel or Browse….
    #[gpui_kit::test]
    fn enter_presses_the_focused_dialog_button(cx: &mut TestAppContext) {
        let (e, mut vcx) = dialog_window(cx, "see\n");
        vcx.update(|window, cx| e.update(cx, |e, cx| e.open_link_dialog(window, cx)));
        vcx.run_until_parked();
        vcx.simulate_input("https://e.com");
        tab_to(&mut vcx, "Cancel");
        press(&mut vcx, "enter");
        assert!(!dialog_open(&mut vcx));
        assert_eq!(e.read_with(&vcx, |e, _| e.buffer.text()), "see\n");

        vcx.update(|window, cx| e.update(cx, |e, cx| e.open_image_dialog(window, cx)));
        vcx.run_until_parked();
        vcx.simulate_input("pic.png");
        tab_to(&mut vcx, "Browse…");
        press(&mut vcx, "enter");
        assert!(vcx.did_prompt_for_paths(), "Enter opens the file picker");
        assert!(dialog_open(&mut vcx));
        assert_eq!(e.read_with(&vcx, |e, _| e.buffer.text()), "see\n");
        vcx.simulate_path_prompt_response(|_| None);
        vcx.run_until_parked();

        // On Insert, Enter inserts.
        tab_to(&mut vcx, "Insert");
        press(&mut vcx, "enter");
        assert!(!dialog_open(&mut vcx));
        let text = e.read_with(&vcx, |e, _| e.buffer.text());
        assert!(text.contains("](pic.png)"), "{text:?}");
    }

    /// Enter on the dialog's own × closes it, as Space does, and inserts
    /// nothing. A click on a blank part of the dialog leaves the keyboard in
    /// the field, where Enter still inserts.
    #[gpui_kit::test]
    fn enter_on_the_close_button_inserts_nothing(cx: &mut TestAppContext) {
        use gpui_kit::test::TestQueryExt as _;
        let (e, mut vcx) = dialog_window(cx, "see\n");
        let open = |vcx: &mut gpui_kit::VisualTestContext| {
            vcx.update(|window, cx| e.update(cx, |e, cx| e.open_link_dialog(window, cx)));
            vcx.run_until_parked();
            vcx.simulate_input("https://e.com");
        };
        open(&mut vcx);
        tab_to(&mut vcx, "Close");
        press(&mut vcx, "enter");
        assert!(!dialog_open(&mut vcx));
        assert_eq!(e.read_with(&vcx, |e, _| e.buffer.text()), "see\n");

        open(&mut vcx);
        // Left of the footer's buttons, which are at its end.
        let cancel = vcx.update(|w, _| w.find_by_label("Cancel")).bounds();
        let blank = gpui_kit::point(cancel.left() - gpui_kit::px(60.), cancel.center().y);
        vcx.simulate_click(blank, gpui_kit::Modifiers::none());
        vcx.run_until_parked();
        press(&mut vcx, "enter");
        assert!(!dialog_open(&mut vcx));
        let text = e.read_with(&vcx, |e, _| e.buffer.text());
        assert!(text.contains("](https://e.com)"), "{text:?}");
    }

    /// A click on Insert inserts whatever has the keyboard: a click does
    /// not focus a button, so it can still be on Browse… or Cancel.
    #[gpui_kit::test]
    fn a_click_on_insert_inserts_from_any_focus(cx: &mut TestAppContext) {
        use gpui_kit::test::TestQueryExt as _;
        let (e, mut vcx) = dialog_window(cx, "see\n");
        for (focused, path) in [
            ("Browse…", "one.png"),
            ("Cancel", "two.png"),
            ("Close", "three.png"),
        ] {
            vcx.update(|window, cx| e.update(cx, |e, cx| e.open_image_dialog(window, cx)));
            vcx.run_until_parked();
            vcx.simulate_input(path);
            tab_to(&mut vcx, focused);
            let insert = vcx.update(|w, _| w.find_by_label("Insert")).bounds();
            vcx.simulate_click(insert.center(), gpui_kit::Modifiers::none());
            vcx.run_until_parked();
            assert!(!vcx.did_prompt_for_paths(), "from {focused}");
            assert!(!dialog_open(&mut vcx), "from {focused}");
            let text = e.read_with(&vcx, |e, _| e.buffer.text());
            assert_eq!(text.matches(path).count(), 1, "from {focused}: {text:?}");
            assert!(vcx.update(|w, cx| e.read(cx).view.focus.is_focused(w)));
        }
    }

    /// Space on the focused Insert button presses it: the button itself
    /// confirms, not a wrapper around it no key reaches.
    #[gpui_kit::test]
    fn space_presses_insert(cx: &mut TestAppContext) {
        let (e, mut vcx) = dialog_window(cx, "see\n");
        vcx.update(|window, cx| e.update(cx, |e, cx| e.open_link_dialog(window, cx)));
        vcx.run_until_parked();
        vcx.simulate_input("https://e.com");
        tab_to(&mut vcx, "Insert");
        press(&mut vcx, "space");
        assert!(!dialog_open(&mut vcx));
        let text = e.read_with(&vcx, |e, _| e.buffer.text());
        assert!(text.contains("](https://e.com)"), "{text:?}");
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
