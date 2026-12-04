//! Agent Edits on the live Document (PRD 4.9, ADR-0004): the entry point
//! the Agent socket calls, and the fading tint that shows where one landed.
//!
//! The matching is `markaround_text::agent`. Here the planned pieces are
//! applied as one undo step of their own, the caret and selection of every
//! View are carried through them rather than moved to the edit, and the
//! replaced text is tinted in every View for `TINT_FADE`.

use crate::Editor;
use gpui_kit::Context;
use markaround_text::agent::{self, AgentEditError, Replacement};
use std::ops::Range;
use std::time::{Duration, Instant};

/// How long an Agent Edit's tint takes to fade out.
pub(crate) const TINT_FADE: Duration = Duration::from_millis(2000);

/// What an applied Agent Edit did.
// Read by the Agent socket, which is wired to `apply_agent_edit` next.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentEditReport {
    /// How many matches were replaced; 0 when every new text equalled
    /// its old one (nothing changed, and no undo step was made).
    pub(crate) replaced: usize,
    /// Where each replacement's new text now lies, in byte offsets.
    pub(crate) ranges: Vec<Range<usize>>,
}

/// The most span-by-edit steps carrying tints through the edits since
/// they were last looked at may take; past it they are dropped instead (a
/// replace-all of many matches, then its Undo, would otherwise cost the
/// product of the two on the UI thread).
const TINT_MAP_BUDGET: usize = 1 << 20;

/// The tinted ranges of a Document's latest Agent Edits, shared by every
/// View, as offsets in the text of `revision`: non-empty, sorted and
/// disjoint, each with when it landed.
#[derive(Debug, Default)]
pub(crate) struct AgentTints {
    revision: u64,
    spans: Vec<(Range<usize>, Instant)>,
}

impl AgentTints {
    /// Carry the spans through the Buffer's edits since `revision`. A span
    /// whose text was replaced, even in part (an Undo of the Agent Edit, a
    /// paste over it), is dropped: what it showed is gone. Text inserted
    /// at either end stays outside it. All are dropped when the edits are
    /// no longer known, or too many to follow.
    fn follow(&mut self, buffer: &markaround_text::Buffer) {
        let since = std::mem::replace(&mut self.revision, buffer.revision());
        if since == self.revision || self.spans.is_empty() {
            return;
        }
        let affordable = buffer
            .edit_count_since(since)
            .is_some_and(|n| n.saturating_mul(self.spans.len()) <= TINT_MAP_BUDGET);
        let Some(edits) = buffer.edits_since(since).filter(|_| affordable) else {
            self.spans.clear();
            return;
        };
        for (at, removed, inserted) in edits {
            self.spans
                .retain_mut(|(r, _)| follow_span(r, at, removed, inserted));
        }
    }

    /// Add `ranges`, tinted from `now`, to spans already carried to the
    /// current text, keeping them sorted and disjoint (where two would
    /// overlap, the newer stays).
    fn add(&mut self, ranges: &[Range<usize>], now: Instant) {
        self.spans.extend(
            ranges
                .iter()
                .filter(|r| !r.is_empty())
                .map(|r| (r.clone(), now)),
        );
        self.spans.sort_by_key(|(r, _)| r.start);
        let mut kept: Vec<(Range<usize>, Instant)> = Vec::with_capacity(self.spans.len());
        for s in self.spans.drain(..) {
            match kept.last_mut() {
                Some(last) if s.0.start < last.0.end => {
                    if s.1 >= last.1 {
                        *last = s;
                    }
                }
                _ => kept.push(s),
            }
        }
        self.spans = kept;
    }
}

/// Carry span `r` through `removed` bytes at `at` replaced by `inserted`
/// bytes. False when the span's text was replaced, so it goes.
fn follow_span(r: &mut Range<usize>, at: usize, removed: usize, inserted: usize) -> bool {
    let end = at + removed;
    if removed > 0 && at < r.end && end > r.start {
        return false;
    }
    if end <= r.start {
        // Before the span, or inserted at its start: it moves.
        *r = r.start - removed + inserted..r.end - removed + inserted;
    } else if at < r.end {
        // Inserted inside it: the span takes it in.
        r.end += inserted;
    }
    true
}

impl Editor {
    /// Apply one Agent Edit: each replacement's old text, which must occur
    /// once (or every time, with `all`), becomes its new text, all of them
    /// together or none. It is one undo step of its own, makes the
    /// Document Dirty, and is never saved here. Allowed in Reading Mode;
    /// refused in a read-only Document and while a dialog is open on it.
    // The Agent socket's `edit` command calls this; it is wired next.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn apply_agent_edit(
        &mut self,
        edits: &[Replacement],
        cx: &mut Context<Self>,
    ) -> Result<AgentEditReport, AgentEditError> {
        let report = self.agent_edit(edits, Instant::now())?;
        cx.notify();
        Ok(report)
    }

    fn agent_edit(
        &mut self,
        edits: &[Replacement],
        now: Instant,
    ) -> Result<AgentEditReport, AgentEditError> {
        if let Some(why) = &self.read_only {
            return Err(AgentEditError::ReadOnly(why.clone()));
        }
        // The dialogs that belong to this Document. Window-level ones
        // (Insert Link, the palette) are for the Agent socket to check
        // where it finds the window.
        if self.closing || self.saving_as || self.any_view_asks_about_a_table() {
            return Err(AgentEditError::DialogOpen);
        }
        let pieces = agent::plan(&self.buffer.text(), self.buffer.line_ending(), edits)?;
        if pieces.is_empty() {
            return Ok(AgentEditReport {
                replaced: 0,
                ranges: vec![],
            });
        }
        // A composition becomes text as typed, its own undo step, before
        // the Agent's; the journal is written once, after both.
        if self.marked.take().is_some() {
            self.buffer.commit_group();
        }
        let before = self.buffer.revision();
        let removed = match pieces.as_slice() {
            [p] => self.buffer.slice(p.range.clone()),
            _ => None,
        };
        let edits: Vec<_> = pieces
            .iter()
            .map(|p| (p.range.clone(), p.text.as_str()))
            .collect();
        // `plan` gives sorted, disjoint ranges on char boundaries of this
        // very text, so the Buffer refuses nothing; were it to, nothing
        // changed.
        if self.buffer.replace_all(&edits).is_err() {
            return Err(AgentEditError::NoMatch { replacement: 0 });
        }
        // This View's caret and selection stay on their text; the others'
        // follow when they are next drawn (`views.rs`), as one change.
        let mut o = [self.caret, self.anchor];
        self.buffer.map_offsets(before, &mut o);
        [self.caret, self.anchor] = o;
        match (pieces.as_slice(), removed) {
            ([p], Some(removed)) => {
                let start = p.range.start;
                self.live
                    .lens
                    .edited(&self.buffer, start, &removed, p.text.len());
                self.live.note_edit(start, removed, p.text.len());
            }
            _ => self.live.reset(),
        }
        self.goal_x = None;
        self.after_edit();
        self.settle_in_cell();
        let ranges = agent::landed(&pieces);
        self.tint(&ranges, now);
        Ok(AgentEditReport {
            replaced: pieces.len(),
            ranges,
        })
    }

    /// Tint `ranges` of the current text from `now`, keeping earlier tints
    /// that have not faded or been replaced. A pure deletion has nothing
    /// to tint.
    fn tint(&mut self, ranges: &[Range<usize>], now: Instant) {
        self.agent_tints.follow(&self.buffer);
        self.agent_tints.add(ranges, now);
    }

    /// The Agent Edit tints showing at `now` that overlap `bytes` (the
    /// painted part of the text), carried through any edits since, with
    /// how strongly each shows: 1 when new, falling to 0 at `TINT_FADE`.
    /// Faded ones are dropped. Empty when nothing in `bytes` is tinted: no
    /// frame is then needed for them (PRD 3, idle CPU).
    pub(crate) fn agent_tints(
        &mut self,
        now: Instant,
        bytes: Range<usize>,
    ) -> Vec<(Range<usize>, f32)> {
        let t = &mut self.agent_tints;
        if t.spans.is_empty() {
            return vec![];
        }
        t.follow(&self.buffer);
        t.spans
            .retain(|(_, at)| now.saturating_duration_since(*at) < TINT_FADE);
        // Sorted and disjoint, so their ends are sorted too.
        let from = t.spans.partition_point(|(r, _)| r.end <= bytes.start);
        let to = t.spans.partition_point(|(r, _)| r.start < bytes.end);
        t.spans
            .get(from..to.max(from))
            .unwrap_or_default()
            .iter()
            .map(|(r, at)| {
                let age = now.saturating_duration_since(*at).as_secs_f32();
                (r.clone(), 1.0 - age / TINT_FADE.as_secs_f32())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::live::ViewMode;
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

    /// Every byte: the whole Document in view.
    const EVERYWHERE: Range<usize> = 0..usize::MAX;

    fn rep(old: &str, new: &str) -> Replacement {
        Replacement {
            old: old.into(),
            new: new.into(),
            all: false,
        }
    }

    #[gpui_kit::test]
    fn an_agent_edit_is_one_undo_step_apart_from_typing(cx: &mut TestAppContext) {
        let w = editor(cx, "alpha beta gamma\n");
        w.update(cx, |e, _, cx| {
            e.move_to(5, false, false);
            e.insert("!", false);
            let r = e
                .apply_agent_edit(&[rep("gamma", "GAMMA"), rep("beta", "beta")], cx)
                .unwrap();
            assert_eq!(r.replaced, 1, "the no-op replacement changes nothing");
            assert_eq!(r.ranges, vec![12..17]);
            assert_eq!(e.buffer.text(), "alpha! beta GAMMA\n");
            assert!(e.buffer.is_dirty());
            // Typing after it is a step of its own too.
            e.insert("?", false);
            e.undo();
            assert_eq!(e.buffer.text(), "alpha! beta GAMMA\n");
            e.undo();
            assert_eq!(e.buffer.text(), "alpha! beta gamma\n");
            e.undo();
            assert_eq!(e.buffer.text(), "alpha beta gamma\n");
            assert!(!e.buffer.is_dirty());
            e.redo();
            e.redo();
            assert_eq!(e.buffer.text(), "alpha! beta GAMMA\n");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_failed_agent_edit_changes_nothing(cx: &mut TestAppContext) {
        let w = editor(cx, "x y x\n");
        w.update(cx, |e, _, cx| {
            let err = e
                .apply_agent_edit(&[rep("y", "Y"), rep("x", "X")], cx)
                .unwrap_err();
            assert_eq!(
                err,
                AgentEditError::Ambiguous {
                    replacement: 1,
                    count: 2
                }
            );
            assert_eq!(e.buffer.text(), "x y x\n");
            assert!(!e.buffer.is_dirty());
            assert!(e.buffer.undo().is_none(), "no undo step was made");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn the_caret_and_selection_elsewhere_stay_on_their_text(cx: &mut TestAppContext) {
        let w = editor(cx, "one two three four\n");
        w.update(cx, |e, _, cx| {
            // "three" selected, caret at its end.
            e.select_range(8..13);
            e.follow_caret = false;
            e.apply_agent_edit(&[rep("one", "ONE ONE"), rep("four", "4")], cx)
                .unwrap();
            assert_eq!(e.buffer.text(), "ONE ONE two three 4\n");
            assert_eq!(e.selected_text(), "three");
            assert_eq!((e.anchor, e.caret), (12, 17));
            assert!(!e.follow_caret, "the view does not scroll to the edit");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn an_open_composition_is_committed_first(cx: &mut TestAppContext) {
        use gpui_kit::EntityInputHandler;
        let w = editor(cx, "ab\n");
        w.update(cx, |e, win, cx| {
            e.move_to(2, false, false);
            e.replace_and_mark_text_in_range(None, "n", None, win, cx);
            assert!(e.marked.is_some());
            e.apply_agent_edit(&[rep("a", "A")], cx).unwrap();
            assert!(e.marked.is_none());
            assert_eq!(e.buffer.text(), "Abn\n");
            e.undo();
            assert_eq!(e.buffer.text(), "abn\n", "the composition is its own step");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn every_view_keeps_its_caret_through_a_large_replace_all(cx: &mut TestAppContext) {
        let text = format!("{}END\n", "x\n".repeat(400));
        let w = editor(cx, &text);
        w.update(cx, |e, window, cx| {
            let first = e.view_id();
            let end = text.len() - 4;
            e.move_to(end, false, false);
            let other = e.add_view(window, cx);
            e.with_view(other, |e| e.move_to(end + 1, false, false));
            let r = e
                .apply_agent_edit(
                    &[Replacement {
                        old: "x".into(),
                        new: "yy".into(),
                        all: true,
                    }],
                    cx,
                )
                .unwrap();
            assert_eq!(r.replaced, 400);
            let now = e.buffer.text().len() - 4;
            assert_eq!(e.view_id(), first);
            assert_eq!(e.caret, now);
            let theirs = e.with_view(other, |e| e.caret).unwrap();
            assert_eq!(theirs, now + 1, "past CHANGE_LOG pieces, still followed");
            // Both views see the tint.
            let t = Instant::now();
            assert_eq!(e.agent_tints(t, EVERYWHERE).len(), 400);
            assert_eq!(
                e.with_view(other, |e| e.agent_tints(t, EVERYWHERE).len()),
                Some(400)
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn reading_mode_takes_agent_edits_and_undoes_them(cx: &mut TestAppContext) {
        let w = editor(cx, "# Title\n\ntext\n");
        w.update(cx, |e, _, cx| {
            e.live.mode = ViewMode::Reading;
            e.insert("typed", false);
            assert_eq!(e.buffer.text(), "# Title\n\ntext\n", "typing is locked");
            e.apply_agent_edit(&[rep("text", "new text")], cx).unwrap();
            assert_eq!(e.buffer.text(), "# Title\n\nnew text\n");
            e.undo();
            assert_eq!(e.buffer.text(), "# Title\n\ntext\n");
            e.redo();
            assert_eq!(e.buffer.text(), "# Title\n\nnew text\n");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn read_only_documents_and_open_dialogs_refuse(cx: &mut TestAppContext) {
        let w = editor(cx, "abc\n");
        w.update(cx, |e, _, cx| {
            e.read_only = Some("Not UTF-8 text: opened read-only.".into());
            assert!(matches!(
                e.apply_agent_edit(&[rep("a", "b")], cx),
                Err(AgentEditError::ReadOnly(_))
            ));
            e.read_only = None;
            e.saving_as = true;
            assert_eq!(
                e.apply_agent_edit(&[rep("a", "b")], cx),
                Err(AgentEditError::DialogOpen)
            );
            e.saving_as = false;
            e.closing = true;
            assert_eq!(
                e.apply_agent_edit(&[rep("a", "b")], cx),
                Err(AgentEditError::DialogOpen)
            );
            assert_eq!(e.buffer.text(), "abc\n");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn the_drop_hidden_cells_question_holds_agent_edits_off(cx: &mut TestAppContext) {
        use crate::structure::{Outcome, TableCommand};
        let doc = "| a | b |\n|---|---|\n| 1 | 2 | 3 |\n\ntext\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, cx| {
            e.move_to(3, false, false);
            assert_eq!(
                e.table_command(TableCommand::InsertRowBelow),
                Outcome::Confirm(1)
            );
            assert_eq!(
                e.apply_agent_edit(&[rep("text", "new")], cx),
                Err(AgentEditError::DialogOpen)
            );
            assert_eq!(e.buffer.text(), doc);
            // The answer still acts on the table, then the Agent may edit.
            assert!(e.confirm_structural());
            e.apply_agent_edit(&[rep("text", "new")], cx).unwrap();
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn tints_move_with_later_edits_and_fade_out(cx: &mut TestAppContext) {
        let w = editor(cx, "one two\n");
        w.update(cx, |e, _, _| {
            let t0 = Instant::now();
            e.agent_edit(&[rep("two", "2!")], t0).unwrap();
            assert_eq!(e.agent_tints(t0, EVERYWHERE), vec![(4..6, 1.0)]);
            // Typed before it, and right after it: the tint moves, and
            // does not take in the typing.
            e.move_to(0, false, false);
            e.insert(">", true);
            e.move_to(7, false, false);
            e.insert("x", true);
            let half = t0 + TINT_FADE / 2;
            let t = e.agent_tints(half, EVERYWHERE);
            assert_eq!(t.len(), 1);
            assert_eq!(t[0].0, 5..7);
            assert!((t[0].1 - 0.5).abs() < 0.01);
            // Faded: gone, and no more frames are wanted.
            assert!(e.agent_tints(t0 + TINT_FADE, EVERYWHERE).is_empty());
            assert!(e.agent_tints.spans.is_empty());
            // A pure deletion tints nothing.
            e.agent_edit(&[rep("one", "")], t0 + TINT_FADE).unwrap();
            assert!(e.agent_tints.spans.is_empty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn undoing_an_agent_edit_takes_its_tint_away(cx: &mut TestAppContext) {
        let w = editor(cx, "one text two\n");
        w.update(cx, |e, _, _| {
            let t0 = Instant::now();
            e.agent_edit(&[rep("text", "new text")], t0).unwrap();
            assert_eq!(e.agent_tints(t0, EVERYWHERE), vec![(4..12, 1.0)]);
            e.undo();
            assert!(
                e.agent_tints(t0, EVERYWHERE).is_empty(),
                "the original text is not the Agent's"
            );
            // A paste over part of a tint takes it away too.
            e.agent_edit(&[rep("two", "2222")], t0).unwrap();
            e.select_range(10..12);
            e.insert("x", true);
            assert!(e.agent_tints(t0, EVERYWHERE).is_empty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn a_huge_replace_all_and_its_undo_drop_the_tints_rather_than_stall(cx: &mut TestAppContext) {
        let text = "ab\n".repeat(20_000);
        let w = editor(cx, &text);
        w.update(cx, |e, _, _| {
            let t0 = Instant::now();
            let all = Replacement {
                old: "a".into(),
                new: "A".into(),
                all: true,
            };
            e.agent_edit(&[all], t0).unwrap();
            assert_eq!(e.agent_tints.spans.len(), 20_000);
            let started = Instant::now();
            // 20 000 spans through 20 000 pieces is over the budget.
            e.undo();
            assert!(e.agent_tints(t0, EVERYWHERE).is_empty());
            assert!(started.elapsed() < std::time::Duration::from_secs(2));
            // Typing (one piece) still carries a large set.
            e.redo();
            e.agent_tints.spans.clear();
            e.tint(&[0..1, 3..4, 6..7], t0);
            e.move_to(0, false, false);
            e.insert(">", true);
            assert_eq!(e.agent_tints(t0, EVERYWHERE).len(), 3);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn only_tints_in_view_are_painted_and_ask_for_frames(cx: &mut TestAppContext) {
        let w = editor(cx, "aaa\nbbb\nccc\n");
        w.update(cx, |e, _, _| {
            let t0 = Instant::now();
            e.agent_edit(&[rep("ccc", "CCC")], t0).unwrap();
            // Lines 0 and 1 in view: nothing to paint, so no frames.
            assert!(e.agent_tints(t0, 0..8).is_empty());
            assert_eq!(e.agent_tints(t0, 8..12), vec![(8..11, 1.0)]);
            assert_eq!(e.agent_tints(t0, 10..11).len(), 1, "partly in view");
            assert!(e.agent_tints(t0, 11..12).is_empty());
        })
        .unwrap();
    }

    #[test]
    fn spans_follow_edits_around_them() {
        let f = |mut r: Range<usize>, at, rm, ins| follow_span(&mut r, at, rm, ins).then_some(r);
        assert_eq!(f(4..8, 0, 2, 5), Some(7..11), "replaced before it");
        assert_eq!(f(4..8, 4, 0, 1), Some(5..9), "inserted at its start");
        assert_eq!(f(4..8, 8, 0, 1), Some(4..8), "inserted at its end");
        assert_eq!(f(4..8, 6, 0, 2), Some(4..10), "inserted inside");
        assert_eq!(f(4..8, 8, 3, 0), Some(4..8), "removed after it");
        assert_eq!(f(4..8, 2, 2, 0), Some(2..6), "removed up to it");
        assert_eq!(f(4..8, 7, 2, 0), None, "its end replaced");
        assert_eq!(f(4..8, 0, 10, 1), None, "all of it replaced");
    }
}
