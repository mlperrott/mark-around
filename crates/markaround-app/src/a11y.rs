//! The Document as assistive technology sees it (PRD 4.7, v0.1): its text,
//! caret and selection, through GPUI's AccessKit integration.
//!
//! The Editor's document area is a `MultilineTextInput` node whose children
//! are synthetic `TextRun` nodes holding the Document text as it is in the
//! file (not as Live Preview draws it). The keyboard focus stays on the
//! Editor element; the document node claims it as the active descendant,
//! so screen readers announce the text input and follow its selection.
//!
//! AccessKit counts positions in "characters" of a run, with each
//! character's UTF-8 length listed, and word starts stored as `u8`. So a
//! line is split into runs of at most `MAX_RUN_CHARS` characters, a line
//! break (LF, CR or CRLF, as the Buffer counts lines) is the single last
//! character of its line's last run, and a Document ending in a line break
//! has a final empty run for the caret to sit on.
//!
//! The runs are built only while assistive technology is connected (GPUI
//! calls the builder only then) and are cached on `Buffer::revision`, so a
//! frame without an edit reuses them.

use gpui_kit::accesskit::{Node, NodeId, Role, TextPosition, TextSelection};
use std::rc::Rc;

/// The most characters in one run: AccessKit's word starts are `u8`.
pub(crate) const MAX_RUN_CHARS: usize = 255;

/// A piece of one line of the Document, as one AccessKit `TextRun`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Run {
    /// Byte offset of the run in the Document.
    pub start: usize,
    pub text: String,
    /// Each character's length in bytes (a CRLF is one character).
    pub char_lens: Vec<u8>,
    /// The characters that start a word.
    pub word_starts: Vec<u8>,
}

impl Run {
    fn end(&self) -> usize {
        self.start + self.text.len()
    }

    /// True if the run ends its line with a line break.
    fn ends_line(&self) -> bool {
        self.text.ends_with(['\n', '\r'])
    }
}

/// The Document split into runs. Every byte belongs to exactly one run, in
/// order, and there is always at least one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocumentRuns {
    pub runs: Vec<Run>,
}

fn class(c: char) -> u8 {
    if c.is_alphanumeric() || c == '_' {
        0
    } else if c.is_whitespace() {
        1
    } else {
        2
    }
}

impl DocumentRuns {
    pub(crate) fn new(text: &str) -> Self {
        let mut runs = vec![];
        let mut cur = Run {
            start: 0,
            text: String::new(),
            char_lens: vec![],
            word_starts: vec![],
        };
        let mut prev: Option<char> = None;
        let mut chars = text.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if cur.char_lens.len() == MAX_RUN_CHARS {
                let start = i;
                runs.push(std::mem::replace(
                    &mut cur,
                    Run {
                        start,
                        text: String::new(),
                        char_lens: vec![],
                        word_starts: vec![],
                    },
                ));
            }
            let mut len = c.len_utf8();
            if c == '\r' && chars.peek().map(|&(_, n)| n) == Some('\n') {
                chars.next();
                len += 1;
            }
            // A word starts where the kind of character changes, except
            // that whitespace joins the word before it.
            let starts_word = match prev {
                None => true,
                Some(p) => class(c) != 1 && class(c) != class(p),
            };
            if starts_word {
                // Below MAX_RUN_CHARS, so it fits in a u8.
                cur.word_starts
                    .push(u8::try_from(cur.char_lens.len()).unwrap_or(u8::MAX));
            }
            cur.text.push_str(text.get(i..i + len).unwrap_or_default());
            cur.char_lens.push(len as u8);
            prev = Some(c);
            if c == '\n' || c == '\r' {
                // The line break ends the line's last run.
                let start = i + len;
                runs.push(std::mem::replace(
                    &mut cur,
                    Run {
                        start,
                        text: String::new(),
                        char_lens: vec![],
                        word_starts: vec![],
                    },
                ));
                prev = None;
            }
        }
        // The last line: possibly empty, after a final line break or in an
        // empty Document, where the caret can still sit.
        runs.push(cur);
        Self { runs }
    }

    /// The AccessKit position of Document byte `offset`: the run holding it
    /// and the index of the character starting there. `None` unless
    /// `offset` is a character boundary within the Document. A caret at
    /// the end of a line sits on its line break.
    pub(crate) fn position(&self, offset: usize) -> Option<(usize, usize)> {
        // The last run starting at or before `offset`.
        let ix = self
            .runs
            .partition_point(|r| r.start <= offset)
            .checked_sub(1)?;
        let run = self.runs.get(ix)?;
        if offset > run.end() {
            return None;
        }
        let mut at = run.start;
        for (n, &len) in run.char_lens.iter().enumerate() {
            if at == offset {
                return Some((ix, n));
            }
            at += len as usize;
            if at > offset {
                return None; // inside a character
            }
        }
        // The end of the run: only the end of the Document has no run
        // after it to hold the position.
        (at == offset && !run.ends_line() && ix + 1 == self.runs.len())
            .then_some((ix, run.char_lens.len()))
    }

    /// The Document byte offset of AccessKit position (`run`, `index`), or
    /// `None` if there is no such position. Assistive technology sends
    /// these, so they are checked, not trusted.
    pub(crate) fn offset(&self, run: usize, index: usize) -> Option<usize> {
        let r = self.runs.get(run)?;
        if index > r.char_lens.len() {
            return None;
        }
        let off = r.start
            + r.char_lens
                .get(..index)?
                .iter()
                .map(|&l| l as usize)
                .sum::<usize>();
        // Past a line break is the next run's first position.
        (index < r.char_lens.len() || !r.ends_line() || run + 1 == self.runs.len()).then_some(off)
    }

    /// The selection, as (anchor, focus) run positions.
    pub(crate) fn selection(
        &self,
        anchor: usize,
        caret: usize,
    ) -> Option<((usize, usize), (usize, usize))> {
        Some((self.position(anchor)?, self.position(caret)?))
    }
}

/// What the document node shows for one frame.
pub(crate) struct Snapshot {
    /// The `Buffer::revision` the runs were built from.
    pub revision: u64,
    pub runs: Rc<DocumentRuns>,
    pub anchor: usize,
    pub caret: usize,
    pub read_only: bool,
}

/// The synthetic node ids of the runs, by run index, as the last frame
/// built them, with the `Buffer::revision` of their text: AccessKit names
/// positions by node id, and ids from an older text mean nothing now.
pub(crate) type RunIds = Rc<std::cell::RefCell<(u64, Vec<NodeId>)>>;

impl Snapshot {
    /// Fill in the document node and its runs.
    pub(crate) fn build(self, builder: &mut gpui_kit::A11ySubtreeBuilder, ids: &RunIds) {
        let mut out = Vec::with_capacity(self.runs.runs.len());
        for (i, run) in self.runs.runs.iter().enumerate() {
            let id = builder.synthetic_node_id(i);
            let mut node = Node::new(Role::TextRun);
            node.set_value(run.text.clone());
            node.set_character_lengths(run.char_lens.clone());
            node.set_word_starts(run.word_starts.clone());
            builder.push_child(id, node);
            out.push(id);
        }
        let parent = builder.parent_node();
        if self.read_only {
            parent.set_read_only();
        }
        if let Some((a, f)) = self.runs.selection(self.anchor, self.caret) {
            if let (Some(&an), Some(&fo)) = (out.get(a.0), out.get(f.0)) {
                parent.set_text_selection(TextSelection {
                    anchor: TextPosition {
                        node: an,
                        character_index: a.1,
                    },
                    focus: TextPosition {
                        node: fo,
                        character_index: f.1,
                    },
                });
            }
        }
        *ids.borrow_mut() = (self.revision, out);
    }
}

/// The (anchor, caret) Document offsets of a selection assistive
/// technology asks for, or `None` if it names a node or position that is
/// not in the runs it was built from.
pub(crate) fn requested_selection(
    runs: &DocumentRuns,
    ids: &[NodeId],
    sel: &TextSelection,
) -> Option<(usize, usize)> {
    let at = |p: &TextPosition| {
        let run = ids.iter().position(|&id| id == p.node)?;
        runs.offset(run, p.character_index)
    };
    Some((at(&sel.anchor)?, at(&sel.focus)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn joined(d: &DocumentRuns) -> String {
        d.runs.iter().map(|r| r.text.as_str()).collect()
    }

    #[test]
    fn lines_become_runs_ending_in_their_break() {
        let d = DocumentRuns::new("ab\r\ncd\nef");
        let texts: Vec<_> = d.runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["ab\r\n", "cd\n", "ef"]);
        // CRLF is one character of two bytes.
        assert_eq!(d.runs[0].char_lens, [1, 1, 2]);
        assert_eq!(d.runs[1].start, 4);
    }

    #[test]
    fn a_final_break_and_an_empty_document_leave_a_run_for_the_caret() {
        let d = DocumentRuns::new("a\n");
        assert_eq!(d.runs.len(), 2);
        assert_eq!(d.position(2), Some((1, 0)));
        let e = DocumentRuns::new("");
        assert_eq!(e.runs.len(), 1);
        assert_eq!(e.position(0), Some((0, 0)));
        assert_eq!(e.position(1), None);
    }

    #[test]
    fn a_caret_at_line_end_sits_on_the_break() {
        let d = DocumentRuns::new("ab\ncd");
        assert_eq!(d.position(2), Some((0, 2))); // before '\n'
        assert_eq!(d.position(3), Some((1, 0))); // start of "cd"
        assert_eq!(d.position(5), Some((1, 2))); // end of Document
        assert_eq!(d.offset(0, 3), None, "past the break is the next run");
        assert_eq!(d.offset(1, 2), Some(5));
    }

    #[test]
    fn positions_inside_a_character_are_refused() {
        let d = DocumentRuns::new("é\r\nx");
        assert_eq!(d.position(1), None); // inside 'é'
        assert_eq!(d.position(3), None); // between \r and \n
        assert_eq!(d.position(2), Some((0, 1)));
        assert_eq!(d.offset(0, 9), None);
        assert_eq!(d.offset(7, 0), None);
    }

    #[test]
    fn long_lines_split_into_runs_of_at_most_255_characters() {
        let line = "word ".repeat(120); // 600 characters
        let d = DocumentRuns::new(&format!("{line}\nend"));
        assert!(d.runs.iter().all(|r| r.char_lens.len() <= MAX_RUN_CHARS));
        assert_eq!(d.runs.len(), 4);
        assert!(!d.runs[0].ends_line());
        // A soft split: the end of a run is the next run's start.
        assert_eq!(d.position(255), Some((1, 0)));
        assert_eq!(d.offset(0, 255), Some(255));
    }

    #[test]
    fn words_start_after_whitespace_and_at_a_change_of_kind() {
        let d = DocumentRuns::new("  **bold** text");
        // "  " is the line's leading word; then "**", "bold", "** ", "text".
        assert_eq!(d.runs[0].word_starts, [0, 2, 4, 8, 11]);
    }

    #[test]
    fn a_requested_selection_is_mapped_through_the_run_ids() {
        let d = DocumentRuns::new("ab\ncd");
        let ids = [NodeId(10), NodeId(11)];
        let pos = |node, character_index| TextPosition {
            node: NodeId(node),
            character_index,
        };
        let sel = |a, f| TextSelection {
            anchor: a,
            focus: f,
        };
        assert_eq!(
            requested_selection(&d, &ids, &sel(pos(10, 1), pos(11, 2))),
            Some((1, 5))
        );
        // An unknown node or a position past the run is refused.
        assert_eq!(
            requested_selection(&d, &ids, &sel(pos(99, 0), pos(11, 0))),
            None
        );
        assert_eq!(
            requested_selection(&d, &ids, &sel(pos(11, 3), pos(11, 0))),
            None
        );
    }

    proptest! {
        #[test]
        fn runs_cover_the_document_and_positions_round_trip(
            s in "(\\PC|\r\n|\n|\r| ){0,600}",
        ) {
            let d = DocumentRuns::new(&s);
            prop_assert_eq!(joined(&d), s.clone());
            let mut at = 0;
            for r in &d.runs {
                prop_assert_eq!(r.start, at);
                prop_assert!(r.char_lens.len() <= MAX_RUN_CHARS);
                prop_assert_eq!(r.char_lens.iter().map(|&l| l as usize).sum::<usize>(), r.text.len());
                prop_assert!(r.word_starts.windows(2).all(|w| w[0] < w[1]));
                at += r.text.len();
            }
            let b = markaround_text::Buffer::open(s.as_bytes()).unwrap();
            for off in 0..=s.len() {
                match d.position(off) {
                    Some((run, ix)) => {
                        prop_assert!(b.is_caret_boundary(off));
                        prop_assert_eq!(d.offset(run, ix), Some(off));
                    }
                    None => prop_assert!(!b.is_caret_boundary(off), "caret {} unmapped", off),
                }
            }
            // The runs' lines are the Buffer's lines.
            let breaks = d.runs.iter().filter(|r| r.ends_line()).count();
            prop_assert_eq!(breaks + 1, b.len_lines());
        }
    }
}
