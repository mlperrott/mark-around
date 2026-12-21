//! Footnotes: which the Document defines, and going between a reference and
//! its definition.

use super::*;
use markaround_syntax::decorate::{note_key, note_labels, Note};

/// Where each footnote's definition is (its block's range), by label
/// (`note_key`). GitHub uses the first of two with the same label.
pub(super) type Definitions = HashMap<String, Range<usize>>;

/// The most of a footnote's text its tooltip shows, in characters.
const NOTE_TIP: usize = 200;

impl Editor {
    /// The footnotes defined at the top level of the Document.
    fn note_definitions(&mut self) -> &Definitions {
        let live = &mut self.live;
        let buffer = &self.buffer;
        live.notes.get_or_insert_with(|| {
            let mut all = Definitions::new();
            for b in live.blocks.blocks() {
                if b.kind != BlockKind::Footnote {
                    continue;
                }
                let line = buffer.line_text(buffer.line_of(b.range.start));
                let key = note_labels(&line).next().map(note_key);
                if let Some(key) = key {
                    all.entry(key).or_insert(b.range.clone());
                }
            }
            all
        })
    }

    /// The labels in `text`, the block at `block`, of footnotes the
    /// Document defines. A block of code has none.
    pub(super) fn defined_notes(&mut self, text: &str, block: &Range<usize>) -> Vec<String> {
        let mut labels: Vec<&str> = note_labels(text).collect();
        if labels.is_empty() {
            return vec![];
        }
        let code = self.live.blocks.block_at(block.start).is_some_and(|b| {
            matches!(
                b.kind,
                BlockKind::CodeBlock | BlockKind::Html | BlockKind::MathBlock
            )
        });
        if code {
            return vec![];
        }
        labels.sort_unstable();
        labels.dedup();
        let all = self.note_definitions();
        labels
            .into_iter()
            .filter(|l| all.contains_key(&note_key(l)))
            .map(String::from)
            .collect()
    }

    /// The footnote's reference, or the label of its definition, at
    /// `offset`, in Live Preview or Reading Mode.
    pub(crate) fn note_at(&mut self, offset: usize) -> Option<Note> {
        if !self.view.mode.rendered() {
            return None;
        }
        self.refresh_live();
        let block = self.live.blocks.block_at(offset)?.range.clone();
        self.notes_in(&block)
            .iter()
            .find(|n| n.range.start <= offset && offset < n.range.end)
            .cloned()
    }

    fn notes_in(&mut self, block: &Range<usize>) -> &[Note] {
        self.decorate_blocks(std::slice::from_ref(block));
        self.live
            .decos
            .get(&block.start)
            .map_or(&[], |d| d.notes.as_slice())
    }

    /// The start of what `note` leads to: its footnote's text, or from a
    /// definition the first reference to it.
    fn note_target(&mut self, note: &Note) -> Option<usize> {
        let key = note_key(&note.label);
        if note.definition {
            // Only blocks that say it are decorated to find it.
            let blocks: Vec<Range<usize>> = {
                let buffer = &self.buffer;
                let says = |r: &Range<usize>| {
                    let text = buffer.slice(r.clone()).unwrap_or_default();
                    let mut labels = note_labels(&text);
                    labels.any(|l| note_key(l) == key)
                };
                let all = self.live.blocks.blocks().iter().map(|b| b.range.clone());
                all.filter(says).collect()
            };
            return blocks.iter().find_map(|b| {
                let mut notes = self.notes_in(b).iter();
                notes
                    .find(|n| !n.definition && note_key(&n.label) == key)
                    .map(|n| n.range.start)
            });
        }
        // In the same block (a quote's own), or anywhere.
        let own = self.live.blocks.block_at(note.range.start)?.range.clone();
        let nested = self
            .notes_in(&own)
            .iter()
            .find(|n| n.definition && note_key(&n.label) == key)
            .map(|n| n.range.end);
        let end = match nested {
            Some(end) => end,
            None => {
                let block = self.note_definitions().get(&key)?.clone();
                self.notes_in(&block)
                    .iter()
                    .find(|n| n.definition)
                    .map(|n| n.range.end)?
            }
        };
        let blank = self
            .buffer
            .bytes_from(end)
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .count();
        Some(end + blank)
    }

    /// Put the caret where `note` leads, in view.
    pub(crate) fn follow_note(&mut self, note: &Note) -> bool {
        let Some(to) = self.note_target(note) else {
            return false;
        };
        if !self.buffer.is_caret_boundary(to) {
            return false;
        }
        self.move_to(to, false, false);
        true
    }

    /// What the tooltip of `note` says: how to follow it, and a
    /// reference's footnote.
    pub(super) fn note_tip(&mut self, note: &Note, how: &str) -> String {
        if note.definition {
            return format!("{how} to go to its first reference");
        }
        let text = self.note_target(note).map(|at| {
            let line = self.buffer.line_of(at);
            let from = at - self.buffer.line_start(line);
            let text = self.buffer.line_text(line);
            text.get(from..).unwrap_or_default().trim().to_owned()
        });
        match text.filter(|t| !t.is_empty()) {
            Some(t) => format!(
                "{how} to go to the footnote: {}",
                super::links::cut(&t, NOTE_TIP)
            ),
            None => format!("{how} to go to the footnote"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ViewMode;
    use crate::test_support::editor;
    use gpui_kit::TestAppContext;

    const DOC: &str = "One[^1] and[^Long] not[^x].\n\n| a[^1] |\n|---|\n| b |\n\n\
                       [^1]: The first.\n\n[^long]: Another.\n";

    /// Issue #139: footnotes showed as their source. A number is raised,
    /// another label keeps its brackets, and one not defined is text. The
    /// caret at one shows its source.
    #[gpui_kit::test]
    fn footnotes_are_drawn(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            e.set_view_mode(ViewMode::Reading);
            let shown = |e: &mut crate::Editor, line| e.line_view(line).display;
            assert_eq!(shown(e, 0), "One\u{b9} and[Long] not[^x].");
            assert_eq!(shown(e, 6), "\u{b9} The first.");
            assert_eq!(shown(e, 8), "[long] Another.");
            e.set_view_mode(ViewMode::Live);
            e.move_to(5, false, false);
            assert_eq!(shown(e, 0), "One[^1] and[Long] not[^x].");
            let v = e.line_view(0);
            assert!(v
                .runs
                .iter()
                .any(|(len, st)| *len == 1 && st.note && !st.dim));
            // Its definition gone, the reference is text; and back.
            let def = DOC.find("[^1]:").unwrap();
            assert!(e.replace_range(def..def + 5, "gone", true));
            assert_eq!(shown(e, 0), "One[^1] and[Long] not[^x].");
            e.move_to(0, false, false);
            assert_eq!(shown(e, 0), "One[^1] and[Long] not[^x].");
            e.undo();
            e.move_to(0, false, false);
            assert_eq!(shown(e, 0), "One\u{b9} and[Long] not[^x].");
        })
        .unwrap();
    }

    /// A reference leads to its footnote, and a footnote to its first
    /// reference.
    #[gpui_kit::test]
    fn a_footnote_is_followed_both_ways(cx: &mut TestAppContext) {
        let w = editor(cx, DOC);
        w.update(cx, |e, _, _| {
            let at = |s: &str| DOC.find(s).unwrap();
            let go = |e: &mut crate::Editor, from: usize| {
                let n = e.note_at(from).unwrap();
                assert!(e.follow_note(&n));
                e.view.caret
            };
            assert_eq!(go(e, at("[^1]")), at("The first"));
            assert_eq!(go(e, at("[^Long]") + 2), at("Another"));
            assert_eq!(go(e, at("a[^1]") + 1), at("The first"));
            assert_eq!(go(e, at("[^1]:")), at("[^1]"));
            assert_eq!(go(e, at("[^long]:")), at("[^Long]"));
            assert_eq!(e.note_at(at("[^x]")), None);
            assert_eq!(e.note_at(0), None);
            let (start, tip) = e.tip_at(at("[^Long]")).unwrap();
            assert_eq!(start, at("[^Long]"));
            assert!(tip.ends_with("to go to the footnote: Another."), "{tip}");
            e.set_view_mode(ViewMode::Source);
            assert_eq!(e.note_at(at("[^1]")), None);
        })
        .unwrap();
        // One nobody refers to.
        let w = editor(cx, "[^1]: Alone.\n");
        w.update(cx, |e, _, _| {
            let n = e.note_at(1).unwrap();
            assert!(!e.follow_note(&n));
        })
        .unwrap();
    }
}
