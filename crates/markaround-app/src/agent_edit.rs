//! Agent Edits on the live Document (PRD 4.9, ADR-0004): the entry point
//! the Agent socket calls, and the fading tint that shows where one landed.
//!
//! The matching is `markaround_text::agent`. Here the planned pieces are
//! applied as one undo step of their own, the caret and selection of every
//! View are carried through them rather than moved to the edit, and the
//! replaced text is tinted in every View for `TINT_FADE`.

use crate::Editor;
use gpui_kit::{Context, Window};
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

/// The tinted ranges of a Document's latest Agent Edits, shared by every
/// View, as offsets in the text of `revision`.
#[derive(Debug, Default)]
pub(crate) struct AgentTints {
    revision: u64,
    spans: Vec<(Range<usize>, Instant)>,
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
        if self.closing || self.saving_as {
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
        // the Agent's.
        self.end_composition();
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
    /// that have not faded. A pure deletion has nothing to tint.
    fn tint(&mut self, ranges: &[Range<usize>], now: Instant) {
        self.agent_tints(now);
        let t = &mut self.agent_tints;
        t.revision = self.buffer.revision();
        t.spans.extend(
            ranges
                .iter()
                .filter(|r| !r.is_empty())
                .map(|r| (r.clone(), now)),
        );
    }

    /// The Agent Edit tints still showing at `now`, carried through any
    /// edits since, with how strongly each shows (1 when new, falling to 0
    /// at `TINT_FADE`). Faded ones are dropped; if the edits since are no
    /// longer known, all are.
    pub(crate) fn agent_tints(&mut self, now: Instant) -> Vec<(Range<usize>, f32)> {
        let t = &mut self.agent_tints;
        if t.spans.is_empty() {
            return vec![];
        }
        if t.revision != self.buffer.revision() {
            // Text typed at a tint's start or end stays outside it.
            let mut starts: Vec<usize> = t.spans.iter().map(|(r, _)| r.start).collect();
            let mut ends: Vec<usize> = t.spans.iter().map(|(r, _)| r.end).collect();
            let known = self.buffer.map_offsets(t.revision, &mut starts)
                && self.buffer.map_offsets_before(t.revision, &mut ends);
            if !known {
                t.spans.clear();
            }
            for ((r, _), (s, e)) in t.spans.iter_mut().zip(starts.into_iter().zip(ends)) {
                *r = s..e.max(s);
            }
            t.revision = self.buffer.revision();
        }
        t.spans
            .retain(|(r, at)| !r.is_empty() && now.saturating_duration_since(*at) < TINT_FADE);
        t.spans
            .iter()
            .map(|(r, at)| {
                let age = now.saturating_duration_since(*at).as_secs_f32();
                (r.clone(), 1.0 - age / TINT_FADE.as_secs_f32())
            })
            .collect()
    }

    /// While a tint is fading, ask for the next frame so it keeps
    /// fading; once all have faded, no more frames are asked for (PRD 3,
    /// idle CPU).
    pub(crate) fn animate_tints(&self, window: &mut Window) {
        if !self.agent_tints.spans.is_empty() {
            window.request_animation_frame();
        }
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
            assert_eq!(e.agent_tints(t).len(), 400);
            assert_eq!(e.with_view(other, |e| e.agent_tints(t).len()), Some(400));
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
    fn tints_move_with_later_edits_and_fade_out(cx: &mut TestAppContext) {
        let w = editor(cx, "one two\n");
        w.update(cx, |e, _, _| {
            let t0 = Instant::now();
            e.agent_edit(&[rep("two", "2!")], t0).unwrap();
            assert_eq!(e.agent_tints(t0), vec![(4..6, 1.0)]);
            // Typed before it, and right after it: the tint moves, and
            // does not take in the typing.
            e.move_to(0, false, false);
            e.insert(">", true);
            e.move_to(7, false, false);
            e.insert("x", true);
            let half = t0 + TINT_FADE / 2;
            let t = e.agent_tints(half);
            assert_eq!(t.len(), 1);
            assert_eq!(t[0].0, 5..7);
            assert!((t[0].1 - 0.5).abs() < 0.01);
            // Faded: gone, and no more frames are wanted.
            assert!(e.agent_tints(t0 + TINT_FADE).is_empty());
            assert!(e.agent_tints.spans.is_empty());
            // A pure deletion tints nothing.
            e.agent_edit(&[rep("one", "")], t0 + TINT_FADE).unwrap();
            assert!(e.agent_tints.spans.is_empty());
        })
        .unwrap();
    }
}
