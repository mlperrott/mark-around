//! The text-editing keys that differ by platform: moving and deleting by
//! a word (Ctrl, or Alt on macOS), and macOS's Cmd+arrows and
//! Cmd+Backspace/Delete. `Editor::on_key` handles them, as it does Home
//! and End: they are caret moves and deletions, not commands, so they have
//! no Action, menu item or Command Palette entry.

use crate::live::ViewMode;
use crate::preview::LineView;
use crate::Editor;
use gpui_kit::{Keystroke, Window};
use markaround_text::{next_word_end_in, prev_word_start_in};
use std::ops::Range;

/// How far a delete key reaches from a lone caret (`Editor::delete_by`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    /// Backspace and Delete: a character.
    Char,
    /// To the previous word's start or the next word's end, as a word move
    /// goes (`Buffer::prev_word_start`, `Buffer::next_word_end`).
    Word,
    /// To the caret's row's start or end (`Editor::row_edge`), worked out
    /// only once nothing nearer decides the deletion. In a table cell, to
    /// the cell's text's start or end instead.
    RowEdge,
}

/// A platform's text-editing key (`TextKey::of`). Shift, where it is held,
/// extends the selection for the moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TextKey {
    /// Ctrl+Left/Right, Alt+Left/Right on macOS: by a word.
    Word { right: bool },
    /// Cmd+Left/Right on macOS: to the caret's row's start or end, as Home
    /// and End go.
    RowEdge { end: bool },
    /// Cmd+Up/Down on macOS: to the Document's start or end, as
    /// Cmd/Ctrl+Home/End go.
    DocEdge { end: bool },
    /// Ctrl+Backspace/Delete, Alt+Backspace/Delete on macOS: delete the
    /// previous or next word.
    DeleteWord { forward: bool },
    /// Cmd+Backspace/Delete on macOS: delete to the caret's row's start
    /// or end.
    DeleteToRowEdge { forward: bool },
}

impl TextKey {
    /// The text key `k` is on macOS (`mac`) or elsewhere, if any. Shift may
    /// be held; any other modifier makes it a different key (Cmd+Alt+arrows
    /// and Alt+Shift+arrows insert table rows and columns, and AltGr
    /// arrives as Ctrl+Alt).
    pub(crate) fn of(mac: bool, k: &Keystroke) -> Option<TextKey> {
        let m = k.modifiers;
        // By a word: Ctrl, or Alt on macOS (where Alt+Shift+arrows are free;
        // elsewhere they insert table columns).
        let word = if mac {
            m.alt && !m.control && !m.platform
        } else {
            m.control && !m.alt && !m.platform
        };
        let cmd = mac && m.platform && !m.alt && !m.control;
        if m.function {
            return None;
        }
        let key = k.key.as_str();
        let t = match (word, cmd, key) {
            (true, _, "left" | "right") => TextKey::Word {
                right: key == "right",
            },
            (true, _, "backspace" | "delete") => TextKey::DeleteWord {
                forward: key == "delete",
            },
            (_, true, "left" | "right") => TextKey::RowEdge {
                end: key == "right",
            },
            (_, true, "up" | "down") => TextKey::DocEdge { end: key == "down" },
            (_, true, "backspace" | "delete") => TextKey::DeleteToRowEdge {
                forward: key == "delete",
            },
            _ => return None,
        };
        Some(t)
    }
}

impl Editor {
    /// Do text key `t`; `extend` (Shift) extends the selection for a move.
    /// In a table cell each acts within the cell, as Home, End and the
    /// word moves do there.
    pub(crate) fn text_key(&mut self, t: TextKey, extend: bool, window: &Window) {
        match t {
            TextKey::Word { right } => self.move_word(right, extend),
            TextKey::RowEdge { end } => {
                let key = if end { "end" } else { "home" };
                if !self.cell_key(key, extend) {
                    let to = self.row_edge(end, window);
                    self.move_to(to, extend, false);
                }
            }
            TextKey::DocEdge { end } => {
                let to = if end { self.buffer.len_bytes() } else { 0 };
                self.move_to(to, extend, false);
            }
            TextKey::DeleteWord { forward } => self.delete_by(forward, Reach::Word, Some(window)),
            TextKey::DeleteToRowEdge { forward } => {
                self.delete_by(forward, Reach::RowEdge, Some(window));
            }
        }
    }

    /// Delete the selection, or with a lone caret from the caret as far as
    /// `reach` goes, `forward` or back. A character's deletion is grouped
    /// for undo as typing is; deleting a word or to a row's edge is an undo
    /// step of its own, as Cut is, which neither typing nor another such
    /// deletion joins. A Reach that goes nowhere deletes a character
    /// instead, so at a row's start Cmd+Backspace joins lines as Backspace
    /// does. Selected cells are cleared, and in a table cell only the
    /// cell's text is deleted: a Cell Edit (`Editor::cell_delete`).
    /// `window` lays out the caret's row for `Reach::RowEdge`; without
    /// one, that reach deletes a character.
    pub(crate) fn delete_by(&mut self, forward: bool, reach: Reach, window: Option<&Window>) {
        if self.locked() {
            return;
        }
        // A composition in progress ends first, as typing over it would:
        // its range names the text before this edit.
        self.end_composition();
        let own_step = reach != Reach::Char;
        if own_step {
            self.buffer.commit_group();
        }
        self.delete_reach(forward, reach, window);
        if own_step {
            self.buffer.commit_group();
        }
    }

    /// The display range on `view` (the caret's line as drawn) that a
    /// word deletion from display offset `dc` reaches, `forward` or back,
    /// within `bounds`: the word is found in the text as the user sees it.
    pub(crate) fn shown_word(
        view: &LineView,
        dc: usize,
        forward: bool,
        bounds: Range<usize>,
    ) -> Range<usize> {
        if forward {
            dc..next_word_end_in(&view.display, dc).clamp(dc, bounds.end.max(dc))
        } else {
            prev_word_start_in(&view.display, dc).clamp(bounds.start.min(dc), dc)..dc
        }
    }

    /// A word or row deletion from a lone caret in Live Preview, on the
    /// line as drawn (`LineView::deletion`): hidden syntax goes only with
    /// a token whose drawn text all goes, so none is left orphaned. One
    /// minimal edit per range deleted. False when it is not one, for the
    /// raw path: Source Mode (every byte is drawn), a character, a row
    /// without `window` to lay it out, a table row, or nothing drawn
    /// between the caret and the reach (at a row's edge, where the
    /// deletion takes a character, joining lines).
    fn delete_shown(&mut self, forward: bool, reach: Reach, window: Option<&Window>) -> bool {
        if self.live.mode != ViewMode::Live {
            return false;
        }
        let line = self.buffer.line_of(self.caret);
        let start = self.buffer.line_start(line);
        let col = self.caret - start;
        let (view, disp) = match (reach, window) {
            (Reach::Word, _) => {
                let view = self.line_view(line);
                let dc = view.disp_of(col);
                let disp = Self::shown_word(&view, dc, forward, 0..view.display.len());
                (view, disp)
            }
            (Reach::RowEdge, Some(w)) => {
                // The row as `row_edge` finds it, as a display range: its
                // edge is where it is drawn, not a byte beside hidden
                // syntax.
                let (view, rows) = self.visual_line(line, w);
                let dc = view.disp_of(col);
                let row = rows.row_of(dc);
                let disp = if forward {
                    dc..rows.row_end(row).max(dc)
                } else {
                    rows.range(row).start.min(dc)..dc
                };
                (view, disp)
            }
            _ => return false,
        };
        if view.table.is_some() {
            return false;
        }
        if disp.is_empty() {
            return false;
        }
        let d = view.deletion(disp);
        let mut del: Vec<Range<usize>> = d
            .bytes
            .into_iter()
            .map(|r| start + r.start..start + r.end)
            .collect();
        // A token reaching past the line loses its delimiters on the other
        // lines too when one of them goes here.
        for t in &d.partners {
            del.extend(self.token_marks(t));
        }
        crate::preview::merge(&mut del);
        self.delete_ranges(&del);
        true
    }

    /// Delete `del` (sorted, disjoint document ranges) as one undo step,
    /// and keep the caret where it was among the bytes left. All or none:
    /// nothing changes if a range is off a caret boundary or is refused.
    pub(crate) fn delete_ranges(&mut self, del: &[Range<usize>]) {
        if del.is_empty()
            || del.iter().any(|r| {
                !self.buffer.is_caret_boundary(r.start) || !self.buffer.is_caret_boundary(r.end)
            })
        {
            return;
        }
        let caret = self.caret;
        let before: usize = del
            .iter()
            .map(|r| r.end.min(caret).saturating_sub(r.start))
            .sum();
        // Last first, so that the ranges still to go keep their offsets.
        let done = self.edit_together(|e| {
            del.iter()
                .rev()
                .all(|r| e.splice(r.clone(), "", false).is_some())
        });
        if !done {
            return;
        }
        self.caret = caret - before;
        self.anchor = self.caret;
        self.settle_in_cell();
    }

    /// `delete_by`'s edit, without its undo grouping.
    fn delete_reach(&mut self, forward: bool, reach: Reach, window: Option<&Window>) {
        if self.clear_cell_selection() || self.cell_delete(forward, reach).is_some() {
            return;
        }
        if self.caret == self.anchor && self.delete_shown(forward, reach, window) {
            return;
        }
        if self.caret == self.anchor {
            let to = match reach {
                Reach::Char => self.caret,
                Reach::Word if forward => self.buffer.next_word_end(self.caret),
                Reach::Word => self.buffer.prev_word_start(self.caret),
                // The row is shaped only here: a locked Document, a
                // selection or a cell never needs it.
                Reach::RowEdge => window.map_or(self.caret, |w| self.row_edge(forward, w)),
            };
            let ahead = if forward {
                to > self.caret
            } else {
                to < self.caret
            };
            self.anchor = match (ahead, forward) {
                (true, _) => to,
                (false, true) => self.buffer.next_grapheme(self.caret),
                (false, false) => self.buffer.prev_grapheme(self.caret),
            };
        }
        if self.sel().is_empty() {
            return;
        }
        self.insert("", false);
    }
}

#[cfg(test)]
mod tests {
    use super::TextKey;
    use crate::workspace::Workspace;
    use crate::Editor;
    use gpui_kit::{AppContext as _, Entity, Keystroke, TestAppContext, VisualTestContext};

    const MAC: bool = cfg!(target_os = "macos");
    /// The platform's modifier for Undo and the Document's start and end.
    const M: &str = if MAC { "cmd" } else { "ctrl" };
    /// The platform's modifier for moving and deleting by a word.
    const WORD: &str = if MAC { "alt" } else { "ctrl" };

    fn key(s: &str) -> Keystroke {
        Keystroke::parse(s.to_string().leak()).unwrap()
    }

    /// Each platform's keys map to their text keys, with or without Shift,
    /// and no others do; the same keys on the other platform are nothing
    /// or something else.
    #[test]
    fn each_platform_has_its_text_keys() {
        use TextKey::*;
        let mac: &[(&str, Option<TextKey>)] = &[
            ("cmd-left", Some(RowEdge { end: false })),
            ("cmd-right", Some(RowEdge { end: true })),
            ("cmd-up", Some(DocEdge { end: false })),
            ("cmd-down", Some(DocEdge { end: true })),
            ("cmd-backspace", Some(DeleteToRowEdge { forward: false })),
            ("cmd-delete", Some(DeleteToRowEdge { forward: true })),
            ("alt-backspace", Some(DeleteWord { forward: false })),
            ("alt-delete", Some(DeleteWord { forward: true })),
            ("alt-left", Some(Word { right: false })),
            ("alt-right", Some(Word { right: true })),
            // Not text keys on macOS.
            ("ctrl-backspace", None),
            ("ctrl-left", None),
            ("cmd-home", None),
            ("backspace", None),
            // Cmd+Alt+arrows insert table rows and columns (`ribbon.rs`),
            // and Cmd+Alt+Shift+Backspace deletes the table.
            ("cmd-alt-left", None),
            ("cmd-alt-up", None),
            ("cmd-alt-shift-backspace", None),
            ("cmd-ctrl-left", None),
        ];
        let other: &[(&str, Option<TextKey>)] = &[
            ("ctrl-backspace", Some(DeleteWord { forward: false })),
            ("ctrl-delete", Some(DeleteWord { forward: true })),
            ("ctrl-left", Some(Word { right: false })),
            ("ctrl-right", Some(Word { right: true })),
            // Not text keys elsewhere: Ctrl+Home/End and the rest are the
            // Editor's own (`on_key`), and AltGr is Ctrl+Alt.
            ("ctrl-home", None),
            ("ctrl-up", None),
            ("alt-backspace", None),
            ("ctrl-alt-backspace", None),
            ("alt-shift-left", None),
            ("ctrl-alt-shift-backspace", None),
            ("cmd-left", None),
            ("cmd-backspace", None),
        ];
        for (is_mac, keys) in [(true, mac), (false, other)] {
            for &(s, want) in keys {
                assert_eq!(TextKey::of(is_mac, &key(s)), want, "{s} (mac: {is_mac})");
                // Shift extends the selection; it is the same key.
                let shifted = format!("shift-{s}");
                assert_eq!(
                    TextKey::of(is_mac, &key(&shifted)),
                    want,
                    "{shifted} (mac: {is_mac})"
                );
            }
        }
    }

    /// A Workspace window with all key bindings, showing a file holding
    /// `text`, with the keyboard in its Editor.
    fn window(
        cx: &mut TestAppContext,
        text: &str,
    ) -> (Entity<Editor>, VisualTestContext, tempfile::TempDir) {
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
        vcx.run_until_parked();
        (e, vcx, d)
    }

    /// Press `keys`. On the platform they belong to, or when they are no
    /// text key at all (Undo), they go through the window as typed. The
    /// other platform's text keys run the text key they would be there, so
    /// that what each does is tested on every platform.
    fn press(cx: &mut VisualTestContext, e: &Entity<Editor>, keys: &str) {
        let k = key(keys);
        let theirs = TextKey::of(!MAC, &k).filter(|_| TextKey::of(MAC, &k).is_none());
        match theirs {
            None => cx.simulate_keystrokes(keys),
            Some(t) => {
                let shift = k.modifiers.shift;
                cx.update(|window, cx| e.update(cx, |e, _| e.text_key(t, shift, window)));
            }
        }
        cx.run_until_parked();
    }

    fn text(cx: &VisualTestContext, e: &Entity<Editor>) -> String {
        e.read_with(cx, |e, _| e.buffer.text())
    }

    /// (anchor, caret).
    fn sel(cx: &VisualTestContext, e: &Entity<Editor>) -> (usize, usize) {
        e.read_with(cx, |e, _| (e.anchor, e.caret))
    }

    fn put(cx: &mut VisualTestContext, e: &Entity<Editor>, at: usize) {
        e.update(cx, |e, _| e.move_to(at, false, false));
    }

    /// Arrows, Shift+arrows, Backspace and Delete step over a whole
    /// grapheme cluster: an emoji with its skin tone, a flag, a ZWJ family,
    /// a letter with a combining accent (the e2e repro, `A 👋🏽 🇦🇺`).
    #[gpui_kit::test]
    fn arrows_and_deletes_take_whole_grapheme_clusters(cx: &mut TestAppContext) {
        let (e, mut cx, _d) = window(cx, "A \u{1F44B}\u{1F3FD} \u{1F1E6}\u{1F1FA}\n");
        put(&mut cx, &e, 0);
        for at in [1, 2, 10, 11, 19] {
            press(&mut cx, &e, "right");
            assert_eq!(sel(&cx, &e), (at, at));
        }
        for at in [11, 10, 2] {
            press(&mut cx, &e, "left");
            assert_eq!(sel(&cx, &e), (at, at));
        }
        press(&mut cx, &e, "shift-right");
        assert_eq!(sel(&cx, &e), (2, 10));
        put(&mut cx, &e, 19);
        press(&mut cx, &e, "backspace");
        assert_eq!(text(&cx, &e), "A \u{1F44B}\u{1F3FD} \n");
        put(&mut cx, &e, 2);
        press(&mut cx, &e, "delete");
        assert_eq!(text(&cx, &e), "A  \n");
    }

    #[gpui_kit::test]
    fn deletes_take_a_zwj_family_and_an_accented_letter_whole(cx: &mut TestAppContext) {
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        let (e, mut cx, _d) = window(cx, &format!("{family} cafe\u{301}\n"));
        put(&mut cx, &e, family.len());
        press(&mut cx, &e, "backspace");
        assert_eq!(text(&cx, &e), " cafe\u{301}\n");
        put(&mut cx, &e, 4);
        press(&mut cx, &e, "delete");
        assert_eq!(text(&cx, &e), " caf\n");
    }

    #[gpui_kit::test]
    fn word_keys_delete_words_in_a_paragraph(cx: &mut TestAppContext) {
        let (e, mut cx, _d) = window(cx, "one two three\n");
        // Back from the end of "two": "two" goes.
        put(&mut cx, &e, 7);
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        assert_eq!(text(&cx, &e), "one  three\n");
        assert_eq!(sel(&cx, &e), (4, 4));
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), "one two three\n");
        // Forward from the end of "one": the space and "two" go.
        put(&mut cx, &e, 3);
        press(&mut cx, &e, &format!("{WORD}-delete"));
        assert_eq!(text(&cx, &e), "one three\n");
        assert_eq!(sel(&cx, &e), (3, 3));
        press(&mut cx, &e, &format!("{M}-z"));
        // Shift makes no difference to a deletion.
        put(&mut cx, &e, 13);
        press(&mut cx, &e, &format!("{WORD}-shift-backspace"));
        assert_eq!(text(&cx, &e), "one two \n");
        press(&mut cx, &e, &format!("{M}-z"));
        put(&mut cx, &e, 0);
        press(&mut cx, &e, &format!("{WORD}-shift-delete"));
        assert_eq!(text(&cx, &e), " two three\n");
        press(&mut cx, &e, &format!("{M}-z"));
        // With a selection, only the selection goes.
        e.update(&mut cx, |e, _| e.select_range(5..6));
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        assert_eq!(text(&cx, &e), "one to three\n");
        e.update(&mut cx, |e, _| e.select_range(5..6));
        press(&mut cx, &e, &format!("{WORD}-delete"));
        assert_eq!(text(&cx, &e), "one t three\n");
        // At the Document's edges there is nothing to delete.
        put(&mut cx, &e, 0);
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        assert_eq!(text(&cx, &e), "one t three\n");
    }

    /// A delete key during an IME composition ends it first, keeping its
    /// text: `marked` never outlives the edit, in a paragraph or a cell.
    #[gpui_kit::test]
    fn deleting_ends_an_ime_composition(cx: &mut TestAppContext) {
        use gpui_kit::EntityInputHandler as _;
        let doc = "one two\n\n| ab | x |\n|---|---|\n| 1 | 2 |\n";
        let (e, mut cx, _d) = window(cx, doc);
        let compose = |cx: &mut VisualTestContext, s: &str| {
            cx.update(|window, cx| {
                e.update(cx, |e, cx| {
                    e.replace_and_mark_text_in_range(None, s, None, window, cx)
                })
            });
            assert!(e.read_with(cx, |e, _| e.marked.is_some()), "composing");
        };
        for (at, keys) in [
            (7, format!("{WORD}-backspace")),
            (7, "cmd-backspace".to_string()),
            (7, "backspace".to_string()),
        ] {
            put(&mut cx, &e, at);
            compose(&mut cx, "n");
            press(&mut cx, &e, &keys);
            assert!(e.read_with(&cx, |e, _| e.marked.is_none()), "{keys}");
            press(&mut cx, &e, &format!("{M}-z"));
            press(&mut cx, &e, &format!("{M}-z"));
            assert_eq!(text(&cx, &e), doc, "{keys}");
        }
        // In a cell: the composed text is kept, and only the cell's text
        // is deleted.
        let ab = doc.find("ab").unwrap();
        for keys in [
            format!("{WORD}-backspace"),
            "cmd-backspace".to_string(),
            "backspace".to_string(),
        ] {
            put(&mut cx, &e, ab + 2);
            compose(&mut cx, "n");
            press(&mut cx, &e, &keys);
            assert!(e.read_with(&cx, |e, _| e.marked.is_none()), "{keys}");
            let header = text(&cx, &e).split('\n').nth(2).unwrap().to_string();
            assert_eq!(header.matches('|').count(), 3, "{keys}: {header}");
            press(&mut cx, &e, &format!("{M}-z"));
            press(&mut cx, &e, &format!("{M}-z"));
            assert_eq!(text(&cx, &e), doc, "{keys}");
        }
    }

    /// Deleting a word or to a row's edge is an undo step of its own:
    /// it never joins the typing before or after it, nor another such
    /// deletion, however quickly they follow. In a cell too.
    #[gpui_kit::test]
    fn word_and_row_deletions_are_their_own_undo_steps(cx: &mut TestAppContext) {
        let doc = "one two three\n\n| ab cd | x |\n|---|---|\n| 1 | 2 |\n";
        let (e, mut cx, _d) = window(cx, doc);
        let undo = |cx: &mut VisualTestContext| press(cx, &e, &format!("{M}-z"));
        let cd = doc.find("cd").unwrap();
        for (at, del) in [
            (13, format!("{WORD}-backspace")),
            (13, "cmd-backspace".to_string()),
            (cd + 2, format!("{WORD}-backspace")),
            (cd + 2, "cmd-backspace".to_string()),
        ] {
            put(&mut cx, &e, at);
            cx.simulate_input("xy");
            let typed = text(&cx, &e);
            press(&mut cx, &e, &del);
            let deleted = text(&cx, &e);
            assert_ne!(deleted, typed, "{del}");
            cx.simulate_input("z");
            undo(&mut cx);
            assert_eq!(text(&cx, &e), deleted, "{del}: the typing after is its own");
            undo(&mut cx);
            assert_eq!(text(&cx, &e), typed, "{del}: the deletion is its own");
            undo(&mut cx);
            assert_eq!(text(&cx, &e), doc, "{del}: the typing before is its own");
        }
        // Two word deletions in a row are two steps.
        put(&mut cx, &e, 13);
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        assert!(text(&cx, &e).starts_with("one \n"));
        undo(&mut cx);
        assert!(text(&cx, &e).starts_with("one two \n"));
        undo(&mut cx);
        assert_eq!(text(&cx, &e), doc);
    }

    /// Alt with a key no text key or binding uses does nothing: it is not
    /// the key without Alt. Option+letter still types, and Alt bindings
    /// still run.
    #[gpui_kit::test]
    fn unused_alt_keys_do_nothing(cx: &mut TestAppContext) {
        let doc = "one two\n\n| ab | x |\n|---|---|\n| 1 | 2 |\n";
        let (e, mut cx, _d) = window(cx, doc);
        let ab = doc.find("ab").unwrap();
        for (at, keys) in [
            (4, "cmd-alt-backspace"),
            (4, "cmd-alt-delete"),
            (4, "ctrl-alt-backspace"),
            (4, "alt-enter"),
            (4, "alt-shift-enter"),
            (4, "alt-home"),
            (4, "alt-pagedown"),
            (4, "alt-up"),
            (ab + 1, "alt-up"),
            (ab + 1, "alt-down"),
            (ab + 1, "alt-enter"),
            (ab + 1, "alt-shift-enter"),
        ] {
            put(&mut cx, &e, at);
            press(&mut cx, &e, keys);
            assert_eq!(text(&cx, &e), doc, "{keys} at {at}");
            assert_eq!(sel(&cx, &e), (at, at), "{keys} at {at}");
        }
        // A bound Alt key still runs its Action: a row above the caret's.
        put(&mut cx, &e, ab + 1);
        press(&mut cx, &e, if MAC { "cmd-alt-up" } else { "alt-shift-up" });
        assert_eq!(
            text(&cx, &e).matches('\n').count(),
            doc.matches('\n').count() + 1
        );
        // Windows and Linux: Alt+Backspace/Delete are no text keys there,
        // and delete nothing.
        if !MAC {
            for keys in ["alt-backspace", "alt-delete", "alt-shift-backspace"] {
                put(&mut cx, &e, 4);
                let before = text(&cx, &e);
                cx.simulate_keystrokes(keys);
                cx.run_until_parked();
                assert_eq!(text(&cx, &e), before, "{keys}");
            }
        }
        // Option+letter is text, through the input handler.
        put(&mut cx, &e, 3);
        cx.simulate_input("é");
        assert!(text(&cx, &e).starts_with("oneé two"));
    }

    /// Home, End and Cmd+Left/Right stay in the caret's cell, with Shift
    /// and with a selection in the cell: never across its pipes.
    #[gpui_kit::test]
    fn row_edge_keys_stay_in_a_cell(cx: &mut TestAppContext) {
        let doc = "para\n\n| ab cd | x |\n|---|---|\n| 1 | 2 |\n";
        let (e, mut cx, _d) = window(cx, doc);
        let (ab, cd) = (doc.find("ab").unwrap(), doc.find("cd").unwrap());
        let in_cell = |cx: &mut VisualTestContext| {
            e.update(cx, |e, _| e.cell_cursor().map(|c| (c.row, c.col)))
        };
        let mut keys = vec![("shift-end", "shift-home"), ("end", "home")];
        if MAC {
            keys.push(("cmd-shift-right", "cmd-shift-left"));
            keys.push(("cmd-right", "cmd-left"));
        }
        for (end, home) in keys {
            let extend = end.contains("shift");
            put(&mut cx, &e, ab + 1);
            press(&mut cx, &e, end);
            let want = if extend { ab + 1 } else { cd + 2 };
            assert_eq!(sel(&cx, &e), (want, cd + 2), "{end}");
            assert_eq!(in_cell(&mut cx), Some((0, 0)), "{end}");
            press(&mut cx, &e, home);
            let want = if extend { ab + 1 } else { ab };
            assert_eq!(sel(&cx, &e), (want, ab), "{home}");
            assert_eq!(in_cell(&mut cx), Some((0, 0)), "{home}");
            // Again from a selection in the cell.
            e.update(&mut cx, |e, _| e.select_range(ab..ab + 2));
            press(&mut cx, &e, end);
            let want = if extend { ab } else { cd + 2 };
            assert_eq!(sel(&cx, &e), (want, cd + 2), "{end} with a selection");
            e.update(&mut cx, |e, _| e.select_range(ab + 3..cd + 2));
            press(&mut cx, &e, home);
            let want = if extend { ab + 3 } else { ab };
            assert_eq!(sel(&cx, &e), (want, ab), "{home} with a selection");
            assert_eq!(in_cell(&mut cx), Some((0, 0)), "{home}");
        }
        assert_eq!(text(&cx, &e), doc);
        // Selected cells give way to the caret's cell: End goes to its
        // text's end.
        put(&mut cx, &e, cd + 2);
        press(&mut cx, &e, "shift-right");
        assert!(
            e.read_with(&cx, |e, _| e.cell_sel.is_some()),
            "cells selected"
        );
        let x = doc.find("x |").unwrap();
        press(&mut cx, &e, "end");
        assert!(e.read_with(&cx, |e, _| e.cell_sel.is_none()));
        assert_eq!(sel(&cx, &e), (x + 1, x + 1));
    }

    /// A doc of one line, `line`, with the caret after the first `|`
    /// (which is removed); the line as each delete key leaves it.
    fn deletes_to(cx: &mut TestAppContext, cases: &[(&str, &str, &str)]) {
        for &(line, keys, want) in cases {
            let at = line.find('|').unwrap();
            let doc = format!("{}\n", line.replacen('|', "", 1));
            let (e, mut cx, _d) = window(cx, &doc);
            put(&mut cx, &e, at);
            press(&mut cx, &e, keys);
            assert_eq!(text(&cx, &e), format!("{want}\n"), "{line:?} {keys}");
            // One undo step puts it all back.
            press(&mut cx, &e, &format!("{M}-z"));
            assert_eq!(text(&cx, &e), doc, "{line:?} {keys} undone");
        }
    }

    /// Live Preview: a word is found and deleted in the text as drawn.
    /// Hidden syntax goes only with a token whose drawn text all goes; a
    /// token partly deleted keeps it; and revealed delimiters (the caret's
    /// token) are text, but never left orphaned.
    #[gpui_kit::test]
    fn word_deletion_follows_the_drawn_text(cx: &mut TestAppContext) {
        let back = format!("{WORD}-backspace");
        let fwd = format!("{WORD}-delete");
        deletes_to(
            cx,
            &[
                ("[click](https://example.com) |here", &back, "here"),
                ("**bold** |text", &back, "text"),
                ("see| **bold**", &fwd, "see"),
                ("a `code`| b", &fwd, "a `code`"),
                ("a *em* |b", &back, "a b"),
                ("x **ab cd** |y", &back, "x **ab **y"),
                ("**bold text|**", &back, "**bold **"),
                // The caret at a token's end reveals it: its closing
                // delimiter is the word, and the opening one goes with it.
                ("**bold**|", &back, "bold"),
                ("|**bold** x", &fwd, "bold x"),
            ],
        );
    }

    /// Live Preview: Cmd+Left goes to the line's true start, before
    /// hidden syntax opening it, and Cmd+Backspace/Delete delete the row as
    /// drawn, taking whole the tokens whose drawn text all goes.
    #[gpui_kit::test]
    fn row_keys_keep_hidden_syntax_whole(cx: &mut TestAppContext) {
        for line in [
            "**bold** text",
            "[label](url) text",
            "`code` text",
            "*em* text",
        ] {
            let doc = format!("{line}\n");
            let (e, mut cx, _d) = window(cx, &doc);
            put(&mut cx, &e, line.len());
            press(&mut cx, &e, "cmd-left");
            assert_eq!(sel(&cx, &e), (0, 0), "{line}");
            press(&mut cx, &e, "cmd-shift-right");
            assert_eq!(sel(&cx, &e), (0, line.len()), "{line}");
            put(&mut cx, &e, line.len());
            press(&mut cx, &e, "home");
            assert_eq!(sel(&cx, &e), (0, 0), "{line}: Home as Cmd+Left");
        }
        let back = "cmd-backspace";
        deletes_to(
            cx,
            &[
                ("**bold** text|", back, ""),
                ("[label](url) text|", back, ""),
                ("`code` text|", back, ""),
                ("*em* text|", back, ""),
                ("**bold** te|xt", back, "xt"),
                ("x **ab cd** |y", back, "y"),
                ("|x [label](url)", "cmd-delete", ""),
                ("x| [label](url)", "cmd-delete", "x"),
            ],
        );
    }

    /// Cmd+Delete to the end of a wrapped row that ends in a link's hidden
    /// destination takes the link whole, not its label alone.
    #[gpui_kit::test]
    fn row_deletion_on_a_wrapped_row_takes_links_whole(cx: &mut TestAppContext) {
        let link = "[ab](u)";
        let line = vec![link; 120].join(" ");
        let doc = format!("{line}\n");
        let (e, mut cx, _d) = window(cx, &doc);
        // In the space after the third link: no token is revealed.
        let at = 3 * (link.len() + 1) - 1;
        put(&mut cx, &e, at);
        let row_end = cx.update(|window, cx| e.update(cx, |e, _| e.row_edge(true, window)));
        assert!(row_end < line.len(), "the line wraps");
        press(&mut cx, &e, "cmd-delete");
        let t = text(&cx, &e);
        assert!(t.len() < doc.len(), "{t}");
        assert!(t.starts_with(&[link; 4].join(" ")), "{t}");
        assert_eq!(
            t.matches('[').count(),
            t.matches("](u)").count(),
            "no orphan: {t}"
        );
        assert_eq!(t.matches('[').count(), t.matches(link).count(), "{t}");
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), doc);
    }

    /// Every delete key, on both platforms.
    const DELETES: [&str; 6] = [
        "backspace",
        "delete",
        "alt-backspace",
        "alt-delete",
        "cmd-backspace",
        "cmd-delete",
    ];

    /// CRLF line endings: a deletion at a line's edge takes the CRLF whole,
    /// and one within the line never reaches into it.
    #[gpui_kit::test]
    fn deletions_never_split_a_crlf(cx: &mut TestAppContext) {
        let doc = "one **two**\r\nthree\r\n";
        let (e, mut cx, _d) = window(cx, doc);
        let whole = |t: &str| {
            t.matches("\r\n").count() == t.matches('\r').count()
                && t.matches('\r').count() == t.matches('\n').count()
        };
        let keys: Vec<String> = DELETES.iter().map(|k| k.replace("alt", WORD)).collect();
        for at in [0, 3, 11, 13, 18] {
            for k in &keys {
                put(&mut cx, &e, at);
                press(&mut cx, &e, k);
                let t = text(&cx, &e);
                assert!(whole(&t), "{k} at {at}: {t:?}");
                press(&mut cx, &e, &format!("{M}-z"));
                assert_eq!(text(&cx, &e), doc, "{k} at {at}");
            }
        }
        // At a line's end the line break goes whole; from its start, back.
        put(&mut cx, &e, 11);
        press(&mut cx, &e, &format!("{WORD}-delete"));
        assert_eq!(text(&cx, &e), "one **two**three\r\n");
        press(&mut cx, &e, &format!("{M}-z"));
        put(&mut cx, &e, 13);
        press(&mut cx, &e, "cmd-backspace");
        assert_eq!(text(&cx, &e), "one **two**three\r\n");
        press(&mut cx, &e, &format!("{M}-z"));
        // To the row's end stops before the CRLF.
        put(&mut cx, &e, 0);
        press(&mut cx, &e, "cmd-delete");
        assert_eq!(text(&cx, &e), "\r\nthree\r\n");
    }

    /// A BOM is not text: no deletion reaches it, and it is saved.
    #[gpui_kit::test]
    fn deletions_keep_a_bom(cx: &mut TestAppContext) {
        let (e, mut cx, _d) = window(cx, "\u{FEFF}one **two**\n");
        let bytes = |cx: &VisualTestContext| e.read_with(cx, |e, _| e.buffer.save_bytes());
        // From the end, the deletions stop at the text's start.
        put(&mut cx, &e, 11);
        press(&mut cx, &e, "cmd-backspace");
        assert_eq!(text(&cx, &e), "\n");
        assert_eq!(bytes(&cx), "\u{FEFF}\n".as_bytes());
        press(&mut cx, &e, &format!("{M}-z"));
        put(&mut cx, &e, 3);
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        assert_eq!(bytes(&cx), "\u{FEFF} **two**\n".as_bytes());
        // At the text's start, a deletion back has nothing to take.
        for k in DELETES.iter().map(|k| k.replace("alt", WORD)) {
            put(&mut cx, &e, 0);
            if k.ends_with("backspace") {
                press(&mut cx, &e, &k);
            }
        }
        assert_eq!(bytes(&cx), "\u{FEFF} **two**\n".as_bytes());
    }

    /// An escaped pipe in a cell (`\\|`) is deleted whole or not at all:
    /// never its backslash or its pipe alone.
    #[gpui_kit::test]
    fn deletions_in_a_cell_keep_escaped_pipes_whole(cx: &mut TestAppContext) {
        let doc = "para\n\n| a\\|b c | x |\n|---|---|\n| 1 | 2 |\n";
        let (e, mut cx, _d) = window(cx, doc);
        let header = |cx: &VisualTestContext| text(cx, &e).split('\n').nth(2).unwrap().to_string();
        let pipes = |h: &str| h.matches('|').count() - h.matches("\\|").count();
        let b = doc.find("b c").unwrap();
        // Back by words from after "b": "b", then the escaped pipe, whole.
        put(&mut cx, &e, b + 1);
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        assert!(header(&cx).contains("a\\| c"), "{}", header(&cx));
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        assert!(header(&cx).contains("| a c"), "{}", header(&cx));
        assert!(!header(&cx).contains('\\'), "{}", header(&cx));
        assert_eq!(pipes(&header(&cx)), 3);
        press(&mut cx, &e, &format!("{M}-z"));
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), doc);
        // On from after "a" (the caret reveals the backslash): the escaped
        // pipe goes whole.
        put(&mut cx, &e, b - 2);
        press(&mut cx, &e, &format!("{WORD}-delete"));
        assert!(header(&cx).contains("| ab c"), "{}", header(&cx));
        press(&mut cx, &e, &format!("{M}-z"));
        // To the cell's text's edges.
        put(&mut cx, &e, b + 1);
        press(&mut cx, &e, "cmd-backspace");
        assert!(
            header(&cx).starts_with("|  c") || header(&cx).starts_with("| c"),
            "{}",
            header(&cx)
        );
        assert_eq!(pipes(&header(&cx)), 3, "{}", header(&cx));
        press(&mut cx, &e, &format!("{M}-z"));
        put(&mut cx, &e, b - 2);
        press(&mut cx, &e, "cmd-delete");
        assert!(header(&cx).starts_with("| a "), "{}", header(&cx));
        assert!(!header(&cx).contains('\\'), "{}", header(&cx));
        assert_eq!(pipes(&header(&cx)), 3, "{}", header(&cx));
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), doc);
    }

    /// A deletion in a row with Overflow Cells is a Cell Edit: they stay.
    #[gpui_kit::test]
    fn deletions_in_a_cell_keep_overflow_cells(cx: &mut TestAppContext) {
        let doc = "para\n\n| h1 | h2 |\n|---|---|\n| ab cd | x y | extra |\n";
        let (e, mut cx, _d) = window(cx, doc);
        let row = |cx: &VisualTestContext| text(cx, &e).split('\n').nth(4).unwrap().to_string();
        let keys: Vec<String> = DELETES.iter().map(|k| k.replace("alt", WORD)).collect();
        for at in [doc.find("cd").unwrap(), doc.find(" y").unwrap()] {
            for k in &keys {
                put(&mut cx, &e, at);
                press(&mut cx, &e, k);
                assert_ne!(text(&cx, &e), doc, "{k} at {at}");
                assert!(row(&cx).ends_with("| extra |"), "{k} at {at}: {}", row(&cx));
                assert_eq!(
                    row(&cx).matches('|').count(),
                    4,
                    "{k} at {at}: {}",
                    row(&cx)
                );
                press(&mut cx, &e, &format!("{M}-z"));
                assert_eq!(text(&cx, &e), doc, "{k} at {at}");
            }
        }
    }

    /// In Reading Mode and in a read-only Document no delete key changes
    /// anything, nor dirties the Document.
    #[gpui_kit::test]
    fn deletions_do_nothing_when_locked(cx: &mut TestAppContext) {
        let doc = "one **two** three\n\n| ab | x |\n|---|---|\n| 1 | 2 |\n";
        let keys: Vec<String> = DELETES.iter().map(|k| k.replace("alt", WORD)).collect();
        for reading in [true, false] {
            let (e, mut cx, _d) = window(cx, doc);
            e.update(&mut cx, |e, _| {
                if reading {
                    e.set_view_mode(crate::live::ViewMode::Reading);
                } else {
                    e.read_only = Some("read-only".into());
                }
            });
            for at in [0, 9, 17, doc.find("ab").unwrap() + 1] {
                for k in &keys {
                    put(&mut cx, &e, at);
                    press(&mut cx, &e, k);
                    e.update(&mut cx, |e, _| e.select_range(4..9));
                    press(&mut cx, &e, k);
                }
            }
            assert_eq!(text(&cx, &e), doc, "reading: {reading}");
            assert!(
                !e.read_with(&cx, |e, _| e.buffer.is_dirty()),
                "reading: {reading}"
            );
        }
    }

    /// A token reaching over a line break: when its revealed delimiter on
    /// one line goes, the one on the other line goes too.
    #[gpui_kit::test]
    fn deleting_a_delimiter_takes_its_partner_on_another_line(cx: &mut TestAppContext) {
        let back = format!("{WORD}-backspace");
        for (doc, want) in [
            ("**bold\ntext**\n", "bold\ntext\n"),
            ("[long\nlabel](u)\n", "long\nlabel\n"),
            ("x *em\nph* y\n", "x em\nph y\n"),
        ] {
            let (e, mut cx, _d) = window(cx, doc);
            // At the token's end: revealed, its closing delimiter is the word.
            let at = doc.rfind(['*', ')']).unwrap() + 1;
            put(&mut cx, &e, at);
            press(&mut cx, &e, &back);
            assert_eq!(text(&cx, &e), want, "{doc:?}");
            press(&mut cx, &e, &format!("{M}-z"));
            assert_eq!(text(&cx, &e), doc, "{doc:?}");
        }
        // Hidden and only partly deleted, it keeps both.
        let doc = "**bold\ntext** x\n";
        let (e, mut cx, _d) = window(cx, doc);
        put(&mut cx, &e, doc.len() - 1);
        press(&mut cx, &e, &back);
        press(&mut cx, &e, &back);
        assert_eq!(text(&cx, &e), "**bold\n**\n");
    }

    /// In a cell, a drawn word around a hidden delimiter is two deletions,
    /// the delimiter kept between them, in one Cell Edit's undo step.
    #[gpui_kit::test]
    fn a_cell_deletion_of_two_ranges(cx: &mut TestAppContext) {
        let doc = "para\n\n| **ab cd**ef | x |\n|---|---|\n| 1 | 2 |\n";
        let (e, mut cx, _d) = window(cx, doc);
        let lines = |t: &str| {
            let mut l: Vec<String> = t.split('\n').map(str::to_string).collect();
            let h = l.remove(2);
            (h, l)
        };
        put(&mut cx, &e, doc.find("ef").unwrap() + 2);
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        let (header, others) = lines(&text(&cx, &e));
        assert!(header.starts_with("| **ab ** "), "{header}");
        assert!(header.ends_with("| x |"), "{header}");
        assert_eq!(header.matches('|').count(), 3, "{header}");
        assert_eq!(others, lines(doc).1);
        let after = doc.find("**ab ").unwrap() + "**ab **".len();
        assert_eq!(sel(&cx, &e), (after, after));
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), doc);
    }

    /// Every journal write on this thread is slow until this is dropped.
    struct SlowJournal;

    impl SlowJournal {
        fn of(delay: std::time::Duration) -> Self {
            crate::JOURNAL_DELAY.set(delay);
            Self
        }
    }

    impl Drop for SlowJournal {
        fn drop(&mut self) {
            crate::JOURNAL_DELAY.set(std::time::Duration::ZERO);
        }
    }

    /// A journal write slower than the typing pause is not a pause: one
    /// deletion of several ranges, and a run of typing, stay one undo step
    /// each.
    #[gpui_kit::test]
    fn a_slow_journal_does_not_split_an_undo_step(cx: &mut TestAppContext) {
        let doc = "**bold\ntext**\n\n| **ab cd**ef | x |\n|---|---|\n| 1 | 2 |\n";
        let (e, mut cx, _d) = window(cx, doc);
        assert!(e.read_with(&cx, |e, _| e.journal.is_some()));
        let delay = crate::GROUP_PAUSE + std::time::Duration::from_millis(50);
        let _slow = SlowJournal::of(delay);
        for at in [
            doc.find("text**").unwrap() + "text**".len(),
            doc.find("ef").unwrap() + 2,
        ] {
            put(&mut cx, &e, at);
            press(&mut cx, &e, &format!("{WORD}-backspace"));
            assert_ne!(text(&cx, &e), doc, "deleted at {at}");
            press(&mut cx, &e, &format!("{M}-z"));
            assert_eq!(text(&cx, &e), doc, "the deletion at {at}");
            cx.simulate_input("xy");
            assert_eq!(text(&cx, &e).len(), doc.len() + 2, "typed at {at}");
            press(&mut cx, &e, &format!("{M}-z"));
            assert_eq!(text(&cx, &e), doc, "the typing at {at}");
        }
    }

    /// Source Mode draws every byte, so a word deletion is of the raw text.
    #[gpui_kit::test]
    fn word_deletion_in_source_mode_is_raw(cx: &mut TestAppContext) {
        let (e, mut cx, _d) = window(cx, "**bold** text\n");
        e.update(&mut cx, |e, _| {
            e.set_view_mode(crate::live::ViewMode::Source)
        });
        put(&mut cx, &e, 9);
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        assert_eq!(text(&cx, &e), "**boldtext\n");
    }

    /// In a cell too, a word is deleted as drawn, as a Cell Edit.
    #[gpui_kit::test]
    fn word_deletion_in_a_cell_follows_the_drawn_text(cx: &mut TestAppContext) {
        let doc = "para\n\n| **ab** cd | x |\n|---|---|\n| 1 | 2 |\n";
        let (e, mut cx, _d) = window(cx, doc);
        let header = |cx: &VisualTestContext| text(cx, &e).split('\n').nth(2).unwrap().to_string();
        put(&mut cx, &e, doc.find("cd").unwrap());
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        assert!(header(&cx).starts_with("| cd"), "{}", header(&cx));
        assert!(header(&cx).contains("| x |"), "{}", header(&cx));
        let cd = 8; // "para\n\n| "
        assert_eq!(sel(&cx, &e), (cd, cd));
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), doc);
    }

    #[gpui_kit::test]
    fn word_moves_extend_with_shift(cx: &mut TestAppContext) {
        let (e, mut cx, _d) = window(cx, "one two three\n");
        put(&mut cx, &e, 4);
        press(&mut cx, &e, &format!("{WORD}-right"));
        assert_eq!(sel(&cx, &e), (7, 7));
        press(&mut cx, &e, &format!("{WORD}-shift-left"));
        assert_eq!(sel(&cx, &e), (7, 4));
        press(&mut cx, &e, &format!("{WORD}-shift-right"));
        press(&mut cx, &e, &format!("{WORD}-shift-right"));
        assert_eq!(sel(&cx, &e), (7, 13));
    }

    /// Deleting a word is one undo step, which Redo does again.
    #[gpui_kit::test]
    fn deleting_a_word_is_one_undo_step(cx: &mut TestAppContext) {
        let (e, mut cx, _d) = window(cx, "alpha beta gamma\n");
        put(&mut cx, &e, 10);
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        assert_eq!(text(&cx, &e), "alpha  gamma\n");
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), "alpha beta gamma\n");
        assert!(!e.read_with(&cx, |e, _| e.buffer.is_dirty()));
        press(&mut cx, &e, &format!("{M}-shift-z"));
        assert_eq!(text(&cx, &e), "alpha  gamma\n");
        press(&mut cx, &e, &format!("{M}-z"));
        // Forward too.
        put(&mut cx, &e, 5);
        press(&mut cx, &e, &format!("{WORD}-delete"));
        assert_eq!(text(&cx, &e), "alpha gamma\n");
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), "alpha beta gamma\n");
    }

    /// macOS: Cmd+Left/Right go to the row's edges, Cmd+Up/Down to the
    /// Document's, Shift extending; Cmd+Backspace/Delete delete to the
    /// row's edges.
    #[gpui_kit::test]
    fn cmd_keys_in_a_paragraph(cx: &mut TestAppContext) {
        let (e, mut cx, _d) = window(cx, "one two three\nfour\n");
        let len = text(&cx, &e).len();
        put(&mut cx, &e, 5);
        press(&mut cx, &e, "cmd-left");
        assert_eq!(sel(&cx, &e), (0, 0));
        press(&mut cx, &e, "cmd-right");
        assert_eq!(sel(&cx, &e), (13, 13));
        press(&mut cx, &e, "cmd-shift-left");
        assert_eq!(sel(&cx, &e), (13, 0));
        put(&mut cx, &e, 5);
        press(&mut cx, &e, "cmd-shift-right");
        assert_eq!(sel(&cx, &e), (5, 13));
        press(&mut cx, &e, "cmd-down");
        assert_eq!(sel(&cx, &e), (len, len));
        press(&mut cx, &e, "cmd-up");
        assert_eq!(sel(&cx, &e), (0, 0));
        press(&mut cx, &e, "cmd-shift-down");
        assert_eq!(sel(&cx, &e), (0, len));
        put(&mut cx, &e, 5);
        press(&mut cx, &e, "cmd-shift-up");
        assert_eq!(sel(&cx, &e), (5, 0));
        // To the row's start, and its end; one undo step each.
        put(&mut cx, &e, 7);
        press(&mut cx, &e, "cmd-backspace");
        assert_eq!(text(&cx, &e), " three\nfour\n");
        assert_eq!(sel(&cx, &e), (0, 0));
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), "one two three\nfour\n");
        put(&mut cx, &e, 4);
        press(&mut cx, &e, "cmd-delete");
        assert_eq!(text(&cx, &e), "one \nfour\n");
        press(&mut cx, &e, &format!("{M}-z"));
        // Shift makes no difference to a deletion.
        put(&mut cx, &e, 7);
        press(&mut cx, &e, "cmd-shift-backspace");
        assert_eq!(text(&cx, &e), " three\nfour\n");
        press(&mut cx, &e, &format!("{M}-z"));
        // At a row's start, Cmd+Backspace joins the lines as Backspace does;
        // at its end Cmd+Delete does.
        put(&mut cx, &e, 14);
        press(&mut cx, &e, "cmd-backspace");
        assert_eq!(text(&cx, &e), "one two threefour\n");
        press(&mut cx, &e, &format!("{M}-z"));
        put(&mut cx, &e, 13);
        press(&mut cx, &e, "cmd-delete");
        assert_eq!(text(&cx, &e), "one two threefour\n");
        press(&mut cx, &e, &format!("{M}-z"));
        // With a selection, only the selection goes.
        e.update(&mut cx, |e, _| e.select_range(4..8));
        press(&mut cx, &e, "cmd-backspace");
        assert_eq!(text(&cx, &e), "one three\nfour\n");
        e.update(&mut cx, |e, _| e.select_range(0..4));
        press(&mut cx, &e, "cmd-delete");
        assert_eq!(text(&cx, &e), "three\nfour\n");
    }

    /// On a soft-wrapped line the row keys act on the caret's row, not the
    /// whole line, and the word keys cross a row's break.
    #[gpui_kit::test]
    fn text_keys_on_a_wrapped_line(cx: &mut TestAppContext) {
        let doc = format!("{}end\n", "word ".repeat(80));
        let (e, mut cx, _d) = window(cx, &doc);
        let line_end = doc.len() - 1;
        // The first row ends before the space it broke at.
        put(&mut cx, &e, 0);
        let row0_end = cx.update(|window, cx| e.update(cx, |e, _| e.row_edge(true, window)));
        assert!(row0_end < line_end, "the line wraps");
        let row1 = row0_end + 1;
        put(&mut cx, &e, row1);
        let row1_end = cx.update(|window, cx| e.update(cx, |e, _| e.row_edge(true, window)));
        assert!(row1 < row1_end && row1_end < line_end, "a second row");
        // Cmd+Left/Right: the row's edges, Shift extending.
        put(&mut cx, &e, row1 + 3);
        press(&mut cx, &e, "cmd-left");
        assert_eq!(sel(&cx, &e), (row1, row1));
        press(&mut cx, &e, "cmd-shift-right");
        assert_eq!(sel(&cx, &e), (row1, row1_end));
        put(&mut cx, &e, row1 + 3);
        press(&mut cx, &e, "cmd-right");
        assert_eq!(sel(&cx, &e), (row1_end, row1_end));
        press(&mut cx, &e, "cmd-shift-left");
        assert_eq!(sel(&cx, &e), (row1_end, row1));
        // Cmd+Up/Down: the Document's edges, not the row's.
        put(&mut cx, &e, row1 + 3);
        press(&mut cx, &e, "cmd-down");
        assert_eq!(sel(&cx, &e), (doc.len(), doc.len()));
        put(&mut cx, &e, row1 + 3);
        press(&mut cx, &e, "cmd-shift-up");
        assert_eq!(sel(&cx, &e), (row1 + 3, 0));
        // Cmd+Backspace deletes back to the row's start only.
        put(&mut cx, &e, row1 + 3);
        press(&mut cx, &e, "cmd-backspace");
        let mut want = doc.clone();
        want.replace_range(row1..row1 + 3, "");
        assert_eq!(text(&cx, &e), want);
        assert_eq!(sel(&cx, &e), (row1, row1));
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), doc);
        // Cmd+Delete deletes on to the row's end only.
        put(&mut cx, &e, row1 + 3);
        press(&mut cx, &e, "cmd-delete");
        let mut want = doc.clone();
        want.replace_range(row1 + 3..row1_end, "");
        assert_eq!(text(&cx, &e), want);
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), doc);
        // A word back from a row's start crosses the break: the word and
        // the space it broke at go.
        put(&mut cx, &e, row1);
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        let mut want = doc.clone();
        want.replace_range(row1 - 5..row1, "");
        assert_eq!(text(&cx, &e), want);
        press(&mut cx, &e, &format!("{M}-z"));
        // And a word on from a row's end.
        put(&mut cx, &e, row0_end);
        press(&mut cx, &e, &format!("{WORD}-delete"));
        let mut want = doc.clone();
        want.replace_range(row0_end..row0_end + 5, "");
        assert_eq!(text(&cx, &e), want);
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), doc);
    }

    /// In a table cell the keys act within the cell, and a deletion is a
    /// Cell Edit: only the cell's row is rewritten, and never its pipes.
    #[gpui_kit::test]
    fn text_keys_in_a_table_cell(cx: &mut TestAppContext) {
        let doc = "para\n\n| ab cd | x |\n|---|---|\n| 1 | 2 |\n\nend\n";
        let (e, mut cx, _d) = window(cx, doc);
        let at = |s: &str| doc.find(s).unwrap();
        let (ab, cd) = (at("ab"), at("cd"));
        let in_cell = |cx: &mut VisualTestContext| {
            e.update(cx, |e, _| e.cell_cursor().map(|c| (c.row, c.col)))
        };
        // Only the header's line may change.
        let others = |t: &str| {
            let mut l: Vec<String> = t.split('\n').map(str::to_string).collect();
            l.remove(2);
            l
        };
        let header = |cx: &VisualTestContext| text(cx, &e).split('\n').nth(2).unwrap().to_string();
        put(&mut cx, &e, cd + 2);
        assert_eq!(in_cell(&mut cx), Some((0, 0)), "a grid cell");

        // A word back: "cd" goes, and nothing outside the cell.
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        assert!(!header(&cx).contains("cd"), "{}", header(&cx));
        assert!(header(&cx).contains("ab"));
        assert_eq!(header(&cx).matches('|').count(), 3);
        assert_eq!(others(&text(&cx, &e)), others(doc));
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), doc);

        // A word on from the cell's text's end: nothing, the pipe stays.
        put(&mut cx, &e, cd + 2);
        press(&mut cx, &e, &format!("{WORD}-delete"));
        assert_eq!(text(&cx, &e), doc);
        // A word back from its start: nothing.
        put(&mut cx, &e, ab);
        press(&mut cx, &e, &format!("{WORD}-backspace"));
        assert_eq!(text(&cx, &e), doc);
        // A word on from its start: "ab" goes.
        press(&mut cx, &e, &format!("{WORD}-shift-delete"));
        assert!(!header(&cx).contains("ab"), "{}", header(&cx));
        assert!(header(&cx).contains("cd"));
        assert_eq!(others(&text(&cx, &e)), others(doc));
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), doc);

        // Cmd+Left/Right: the cell's text's start and end.
        put(&mut cx, &e, ab + 1);
        press(&mut cx, &e, "cmd-right");
        assert_eq!(sel(&cx, &e), (cd + 2, cd + 2));
        press(&mut cx, &e, "cmd-left");
        assert_eq!(sel(&cx, &e), (ab, ab));
        // Cmd+Up/Down: the Document's edges.
        press(&mut cx, &e, "cmd-down");
        assert_eq!(sel(&cx, &e), (doc.len(), doc.len()));

        // Cmd+Backspace: back to the cell's start, the pipe staying.
        put(&mut cx, &e, ab + 2);
        press(&mut cx, &e, "cmd-backspace");
        assert!(!header(&cx).contains("ab"), "{}", header(&cx));
        assert!(header(&cx).starts_with('|') && header(&cx).contains("cd"));
        assert_eq!(others(&text(&cx, &e)), others(doc));
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), doc);
        // Cmd+Delete: on to the cell's text's end.
        put(&mut cx, &e, ab + 2);
        press(&mut cx, &e, "cmd-delete");
        assert!(!header(&cx).contains("cd"), "{}", header(&cx));
        assert!(header(&cx).contains("ab") && header(&cx).contains("| x |"));
        assert_eq!(others(&text(&cx, &e)), others(doc));
        press(&mut cx, &e, &format!("{M}-z"));
        assert_eq!(text(&cx, &e), doc);
    }
}
