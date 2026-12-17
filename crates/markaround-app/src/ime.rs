//! The platform text-input handler: all typed text, including IME
//! composition, reaches the buffer through here. Platforms count in UTF-16
//! code units; the buffer counts in bytes, so every range is converted at
//! this boundary, and a range that doesn't name caret positions in the
//! current text is refused rather than clamped.
//!
//! A composition (the `marked` range) is one undo group: it starts a fresh
//! group, and committing closes it. Cancelling reverts the group so a clean
//! Document stays clean. Preedit is never journaled.

use crate::{Editor, PAD};
use gpui_kit::*;
use markaround_text::Reverted;
use std::ops::Range;

impl Editor {
    /// A UTF-16 range as bytes, or `None` if inverted, out of bounds, or
    /// splitting a surrogate pair or a CRLF.
    fn to_bytes_exact(&self, r: &Range<usize>) -> Option<Range<usize>> {
        let a = self.buffer.utf16_to_byte_exact(r.start)?;
        let b = self.buffer.utf16_to_byte_exact(r.end)?;
        (a <= b).then_some(a..b)
    }

    fn to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.buffer.byte_to_utf16(r.start)..self.buffer.byte_to_utf16(r.end)
    }

    /// The range an input event replaces: the one given, else the
    /// composition, else the selection. `None` for an invalid given range.
    fn input_target(&self, range_utf16: Option<Range<usize>>) -> Option<Range<usize>> {
        match range_utf16 {
            Some(r) => self.to_bytes_exact(&r),
            None => Some(self.view.marked.clone().unwrap_or_else(|| self.sel())),
        }
    }

    /// Drop the composition and every edit it made, restoring the caret to
    /// where it began.
    fn cancel_composition(&mut self) {
        self.view.marked = None;
        if let Some(Reverted { caret, change }) = self.buffer.cancel_open_group() {
            self.text_changed(change);
            self.view.caret = caret;
            self.view.anchor = caret;
        }
        // Where the Cell Edit's patch began may be outside the cell.
        self.settle_in_cell();
        self.after_edit();
    }
}

/// Where byte `at` of `typed` is in `written`, the same text as a Cell
/// Edit wrote it: a `|` may have become `\|`, a line break `<br>`.
/// Identical texts map to themselves.
pub(crate) fn written_offset(typed: &str, written: &str, at: usize) -> usize {
    let (t, w) = (typed.as_bytes(), written.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < at && j < w.len() {
        match t.get(i..) {
            Some([b'|', ..]) if w.get(j..j + 2) == Some(b"\\|") => (i, j) = (i + 1, j + 2),
            Some([b'\r', b'\n', ..]) if w.get(j..j + 4) == Some(b"<br>") => (i, j) = (i + 2, j + 4),
            Some([b'\n' | b'\r', ..]) if w.get(j..j + 4) == Some(b"<br>") => {
                (i, j) = (i + 1, j + 4)
            }
            _ => (i, j) = (i + 1, j + 1),
        }
    }
    j.min(written.len())
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let len = self.buffer.byte_to_utf16(self.buffer.len_bytes());
        if range_utf16.start > range_utf16.end || range_utf16.start > len {
            return None;
        }
        // Widen to whole chars: the start rounds down, the end rounds up.
        let a = self.buffer.utf16_to_byte(range_utf16.start);
        let mut b = self.buffer.utf16_to_byte(range_utf16.end);
        if self.buffer.byte_to_utf16(b) < range_utf16.end.min(len) {
            b = self.buffer.next_char(b);
        }
        let r = a..b.max(a);
        *adjusted_range = Some(self.to_utf16(&r));
        self.buffer.slice(r)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.to_utf16(&self.sel()),
            reversed: self.view.caret < self.view.anchor,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.view.marked.as_ref().map(|r| self.to_utf16(r))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.end_composition();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked() {
            return;
        }
        // Line breaks and tabs are text (dictation, text replacements);
        // other control characters never are.
        if text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            self.end_composition();
            cx.notify();
            return;
        }
        let Some(r) = self.input_target(range_utf16) else {
            return;
        };
        if self.view.marked.is_some() {
            if text.is_empty() && self.view.marked.as_ref() == Some(&r) {
                self.cancel_composition();
            } else {
                self.replace_range(r, text, false);
                // Commit: the composition becomes one undo step.
                self.end_composition();
            }
        } else {
            let boundary = text.chars().any(char::is_whitespace);
            self.replace_range(r, text, boundary);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked() {
            return;
        }
        let Some(r) = self.input_target(range_utf16) else {
            return;
        };
        let start = r.start;
        // Where the preedit lands: in a table cell, possibly elsewhere than
        // `r`, and escaped.
        let mut landed = start..start + new_text.len();
        match self.view.marked.clone() {
            Some(m) if new_text.is_empty() && m == r => {
                self.cancel_composition();
                cx.notify();
                return;
            }
            // Unchanged preedit (e.g. moving through candidates): only the
            // selection below changes.
            Some(m) if m == r && self.buffer.slice(m.clone()).as_deref() == Some(new_text) => {}
            Some(_) => match self.splice(r, new_text, false) {
                Some(l) => landed = l,
                None => return,
            },
            None => {
                if new_text.is_empty() {
                    return;
                }
                // A new composition starts its own undo group. Mark first so
                // the preedit is not journaled.
                self.buffer.commit_group();
                self.view.marked = Some(r.clone());
                match self.splice(r, new_text, false) {
                    Some(l) => landed = l,
                    None => {
                        self.view.marked = None;
                        return;
                    }
                }
            }
        }
        let start = landed.start;
        self.view.marked = Some(landed);
        if new_text.is_empty() {
            self.end_composition();
        }
        // The IME's selection is in UTF-16 units relative to the new text,
        // which a Cell Edit may have written differently (`\|`, `<br>`).
        if let Some(sel) = new_selected_range {
            let written = self
                .view
                .marked
                .clone()
                .and_then(|m| self.buffer.slice(m))
                .unwrap_or_else(|| new_text.to_string());
            let to_byte = |u: usize| {
                let mut units = 0;
                for (i, c) in new_text.char_indices() {
                    if units >= u {
                        return written_offset(new_text, &written, i);
                    }
                    units += c.len_utf16();
                }
                written.len()
            };
            let snap = |o: usize| {
                if self.buffer.is_caret_boundary(o) {
                    o
                } else {
                    self.buffer.next_char(o)
                }
            };
            self.view.anchor = snap(start + to_byte(sel.start));
            self.view.caret = snap(start + to_byte(sel.end));
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let len = self.buffer.byte_to_utf16(self.buffer.len_bytes());
        if range_utf16.start > range_utf16.end || range_utf16.start > len {
            return None;
        }
        let a = self.buffer.utf16_to_byte(range_utf16.start);
        let b = self.buffer.utf16_to_byte(range_utf16.end);
        let line = self.buffer.line_of(a);
        // Where the range starts, as drawn (on its row of a wrapped line),
        // and its width on that row (at least a caret's width).
        let (row, x0) = self.point_at(line, a, window);
        let (row_b, x1) = self.point_at(line, b.min(self.buffer.line_end(line)), window);
        let x1 = if row_b == row { x1 } else { x0 };
        let o = element_bounds.origin;
        let g = self.geometry_rc();
        let row_h = g.row_h(line);
        let y = px(PAD + g.y_of(line) + row_h * row as f32) - self.view.scroll_y;
        Some(Bounds::new(
            point(o.x + px(self.view.column.left) + x0, o.y + y),
            size((x1 - x0).max(px(2.0)), px(row_h)),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let o = self.offset_at_point(point)?;
        Some(self.buffer.byte_to_utf16(o))
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        !self.locked()
    }
}

#[cfg(test)]
mod tests {
    use crate::test_support::editor;
    use crate::Editor;
    use gpui_kit::{EntityInputHandler, TestAppContext, WindowHandle};
    use markaround_text::journal::Journal;
    use markaround_text::journal_writer::JournalWriter;

    /// Run `f` on the editor with a window and context.
    fn with<R>(
        cx: &mut TestAppContext,
        w: WindowHandle<Editor>,
        f: impl FnOnce(&mut Editor, &mut gpui_kit::Window, &mut gpui_kit::Context<Editor>) -> R,
    ) -> R {
        w.update(cx, f).unwrap()
    }

    fn at_end(e: &mut Editor) {
        let end = e.buffer.len_bytes();
        e.move_to(end, false, false);
    }

    /// Split panes: assistive technology selecting text in the other view
    /// of the Document makes that view the focused one, ending the
    /// composition in this one as a click there would, rather than closing
    /// its undo group under it.
    #[gpui_kit::test]
    fn a_selection_set_in_another_view_ends_this_ones_composition(cx: &mut TestAppContext) {
        let w = editor(cx, "ab");
        with(cx, w, |e, win, cx| {
            let first = e.view_id();
            let other = e.add_view(win, cx);
            at_end(e);
            e.replace_and_mark_text_in_range(None, "n", None, win, cx);
            assert!(e.view.marked.is_some());
            let sel = gpui_kit::accesskit::TextSelection {
                anchor: gpui_kit::accesskit::TextPosition {
                    node: gpui_kit::accesskit::NodeId(0),
                    character_index: 0,
                },
                focus: gpui_kit::accesskit::TextPosition {
                    node: gpui_kit::accesskit::NodeId(0),
                    character_index: 0,
                },
            };
            e.a11y_select_in(other, &sel, win, cx);
            assert_eq!(e.view_id(), other);
            assert!(e.view.focus.is_focused(win));
            assert_eq!(e.with_view(first, |e| e.view.marked.clone()), Some(None));
            assert_eq!(e.buffer.text(), "abn", "the composed text stays");
        });
    }

    #[gpui_kit::test]
    fn composition_is_one_undo_step(cx: &mut TestAppContext) {
        let w = editor(cx, "ab");
        with(cx, w, |e, win, cx| {
            at_end(e);
            e.replace_and_mark_text_in_range(None, "n", None, win, cx);
            e.replace_and_mark_text_in_range(None, "ni", None, win, cx);
            // A commit containing whitespace must not split the group.
            e.replace_text_in_range(None, "日本 ", win, cx);
            assert_eq!(e.buffer.text(), "ab日本 ");
            assert!(e.view.marked.is_none());
            e.undo();
            assert_eq!(e.buffer.text(), "ab");
        });
    }

    #[gpui_kit::test]
    fn composition_does_not_merge_with_adjacent_typing(cx: &mut TestAppContext) {
        let w = editor(cx, "");
        with(cx, w, |e, win, cx| {
            e.replace_text_in_range(None, "x", win, cx);
            e.replace_and_mark_text_in_range(None, "k", None, win, cx);
            e.replace_text_in_range(None, "か", win, cx);
            e.replace_text_in_range(None, "y", win, cx);
            assert_eq!(e.buffer.text(), "xかy");
            e.undo();
            assert_eq!(e.buffer.text(), "xか");
            e.undo();
            assert_eq!(e.buffer.text(), "x");
        });
    }

    /// An input method ending a composition by deleting other text: what is
    /// left is journaled, and its undo step is closed.
    #[gpui_kit::test]
    fn a_composition_ended_by_a_deletion_elsewhere_is_journaled(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let w = editor(cx, "ab");
        with(cx, w, |e, win, cx| {
            e.journal = Some(JournalWriter::new(Journal::new(
                dir.path(),
                &dir.path().join("doc.md"),
            )));
            at_end(e);
            e.replace_and_mark_text_in_range(None, "n", None, win, cx);
            e.replace_and_mark_text_in_range(Some(0..1), "", None, win, cx);
            assert!(e.view.marked.is_none());
            assert_eq!(e.buffer.text(), "bn");
            assert!(e
                .journal
                .as_ref()
                .unwrap()
                .settled()
                .read()
                .unwrap()
                .is_some());
            at_end(e);
            e.replace_text_in_range(None, "z", win, cx);
            e.undo();
            assert_eq!(e.buffer.text(), "bn");
        });
    }

    #[gpui_kit::test]
    fn cancelled_composition_leaves_document_clean(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let w = editor(cx, "hello");
        with(cx, w, |e, win, cx| {
            e.journal = Some(JournalWriter::new(Journal::new(
                dir.path(),
                &dir.path().join("doc.md"),
            )));
            at_end(e);
            e.replace_and_mark_text_in_range(None, "k", None, win, cx);
            e.replace_and_mark_text_in_range(None, "ka", None, win, cx);
            // Preedit is never journaled.
            assert!(e
                .journal
                .as_ref()
                .unwrap()
                .settled()
                .read()
                .unwrap()
                .is_none());
            e.replace_and_mark_text_in_range(None, "", None, win, cx);
            assert_eq!(e.buffer.text(), "hello");
            assert!(!e.buffer.is_dirty());
            assert_eq!(e.view.caret, 5);
            assert_eq!(e.buffer.undo(), None);
            assert!(e
                .journal
                .as_ref()
                .unwrap()
                .settled()
                .read()
                .unwrap()
                .is_none());
            // X11/Wayland cancel by replacing the marked range with "".
            e.replace_and_mark_text_in_range(None, "k", None, win, cx);
            e.replace_text_in_range(Some(5..6), "", win, cx);
            assert!(!e.buffer.is_dirty());
        });
    }

    #[gpui_kit::test]
    fn invalid_utf16_ranges_are_refused(cx: &mut TestAppContext) {
        let w = editor(cx, "a😀\r\nb");
        with(cx, w, |e, win, cx| {
            #[allow(clippy::reversed_empty_ranges)]
            let bad = [2..3, 4..4, 7..8, 3..1];
            for r in bad {
                e.replace_text_in_range(Some(r.clone()), "X", win, cx);
                e.replace_and_mark_text_in_range(Some(r), "X", None, win, cx);
            }
            assert_eq!(e.buffer.text(), "a😀\r\nb");
            let mut adj = None;
            // A range ending inside the pair widens to the whole char.
            assert_eq!(
                e.text_for_range(1..2, &mut adj, win, cx).as_deref(),
                Some("😀")
            );
            assert_eq!(adj, Some(1..3));
            #[allow(clippy::reversed_empty_ranges)]
            let inverted = 3..1;
            assert_eq!(e.text_for_range(inverted, &mut adj, win, cx), None);
            assert_eq!(e.text_for_range(99..100, &mut adj, win, cx), None);
        });
    }

    #[gpui_kit::test]
    fn multiline_commit_is_inserted(cx: &mut TestAppContext) {
        let w = editor(cx, "");
        with(cx, w, |e, win, cx| {
            e.replace_and_mark_text_in_range(None, "a", None, win, cx);
            e.replace_text_in_range(None, "one\ntwo\tx", win, cx);
            assert_eq!(e.buffer.text(), "one\ntwo\tx");
            assert!(e.view.marked.is_none());
            // Other control characters are refused, and end the composition.
            e.replace_and_mark_text_in_range(None, "k", None, win, cx);
            e.replace_text_in_range(None, "\u{7}", win, cx);
            assert!(e.view.marked.is_none());
            assert_eq!(e.buffer.text(), "one\ntwo\txk");
        });
    }

    #[gpui_kit::test]
    fn read_only_refuses_input(cx: &mut TestAppContext) {
        let w = editor(cx, "abc");
        with(cx, w, |e, win, cx| {
            e.read_only = Some("ro".into());
            assert!(!e.accepts_text_input(win, cx));
            e.replace_and_mark_text_in_range(None, "k", None, win, cx);
            e.replace_text_in_range(None, "x", win, cx);
            assert_eq!(e.buffer.text(), "abc");
            assert!(e.view.marked.is_none());
        });
    }

    #[gpui_kit::test]
    fn reading_mode_turns_input_off(cx: &mut TestAppContext) {
        let w = editor(cx, "abc");
        with(cx, w, |e, win, cx| {
            e.toggle_reading_mode();
            assert!(!e.accepts_text_input(win, cx));
            e.replace_and_mark_text_in_range(None, "k", None, win, cx);
            e.replace_text_in_range(None, "x", win, cx);
            assert_eq!(e.buffer.text(), "abc");
            assert!(e.view.marked.is_none());
            e.toggle_reading_mode();
            assert!(e.accepts_text_input(win, cx));
        });
    }

    #[gpui_kit::test]
    fn edit_drops_drag_unit(cx: &mut TestAppContext) {
        let w = editor(cx, "hello");
        with(cx, w, |e, win, cx| {
            e.view.dragging = true;
            e.view.drag_unit = Some((2, 0..5));
            e.move_to(0, false, false);
            e.move_to(5, true, false);
            e.replace_text_in_range(None, "", win, cx);
            assert_eq!(e.buffer.text(), "");
            assert!(e.view.drag_unit.is_none() && !e.view.dragging);
        });
    }

    #[gpui_kit::test]
    fn altgr_types_text_instead_of_running_shortcuts(cx: &mut TestAppContext) {
        use gpui_kit::{KeyDownEvent, Keystroke};
        let w = editor(cx, "abc");
        fn key(s: &'static str, prefer: bool) -> KeyDownEvent {
            KeyDownEvent {
                keystroke: Keystroke::parse(s).unwrap(),
                is_held: false,
                prefer_character_input: prefer,
            }
        }
        with(cx, w, |e, win, cx| {
            e.move_to(3, false, false);
            // AltGr+Home: Ctrl+Alt with character input.
            e.on_key(&key("ctrl-alt-home", true), win, cx);
            assert_eq!(e.view.caret, 3);
            // Ctrl+Alt is never Ctrl, even without the platform's hint.
            e.on_key(&key("ctrl-alt-a", false), win, cx);
            assert_eq!((e.view.anchor, e.view.caret), (3, 3));
            e.on_key(&key("ctrl-home", false), win, cx);
            assert_eq!(e.view.caret, 0);
        });
    }

    #[gpui_kit::test]
    fn save_ends_composition(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("doc.md");
        std::fs::write(&path, "ab").unwrap();
        let w = editor(cx, "ab");
        with(cx, w, |e, win, cx| {
            e.path = Some(path.clone());
            e.base_hash = markaround_text::journal::content_hash(b"ab");
            at_end(e);
            e.replace_and_mark_text_in_range(None, "k", None, win, cx);
            e.save(cx);
            assert!(e.view.marked.is_none());
            assert!(!e.buffer.is_dirty());
            assert_eq!(std::fs::read(&path).unwrap(), b"abk");
        });
    }

    #[gpui_kit::test]
    fn no_text_arrives_while_locked(cx: &mut TestAppContext) {
        let w = editor(cx, "a\n");
        w.update(cx, |e, win, cx| {
            e.toggle_reading_mode();
            e.replace_text_in_range(None, "x", win, cx);
            e.replace_text_in_range(Some(0..1), "\u{7}", win, cx);
            assert_eq!(e.buffer.text(), "a\n");
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
    }
}
