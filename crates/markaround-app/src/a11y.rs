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
//! has a final empty run for the caret to sit on. Runs of one line are
//! linked with `next_on_line`, so a long line still reads as one line.
//!
//! Only a window of lines around the caret is exposed (as VS Code does),
//! so the cost per frame and per edit does not grow with the Document
//! (PRD section 3). The window moves in blocks of `WINDOW_BLOCK` lines as
//! the caret moves. The runs are built only while assistive technology is
//! connected and are cached on (`Buffer::revision`, window), so a frame
//! without an edit or a window move reuses them.

use gpui_kit::accesskit::{Node, NodeId, Role, TextPosition, TextSelection};
use std::rc::Rc;

/// The most characters in one run: AccessKit's word starts are `u8`.
pub(crate) const MAX_RUN_CHARS: usize = 255;

/// The exposed window moves in blocks of this many lines: it holds the
/// caret's block and two blocks on each side.
pub(crate) const WINDOW_BLOCK: usize = 256;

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

/// A span of whole lines of the Document split into runs. Every byte of
/// the span belongs to exactly one run, in order, and there is always at
/// least one run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocumentRuns {
    pub runs: Vec<Run>,
    /// The span reaches the end of the Document.
    at_end: bool,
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
    /// The window of lines around `caret` (any offset; it is clamped).
    pub(crate) fn window(buffer: &markaround_text::Buffer, caret: usize) -> Self {
        let (first, last) = window_lines(buffer, caret);
        let start = buffer.line_start(first);
        let at_end = last >= buffer.len_lines();
        let end = if at_end {
            buffer.len_bytes()
        } else {
            buffer.line_start(last)
        };
        // Line starts are char boundaries, so the slice is always there.
        let text = buffer.slice(start..end).unwrap_or_default();
        Self::new(&text, start, at_end)
    }

    /// Runs for `text`, a span of whole lines starting at Document offset
    /// `base`; `at_end` if the span ends the Document.
    pub(crate) fn new(text: &str, base: usize, at_end: bool) -> Self {
        let mut runs = vec![];
        let mut cur = Run {
            start: base,
            text: String::new(),
            char_lens: vec![],
            word_starts: vec![],
        };
        let mut prev: Option<char> = None;
        let mut chars = text.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            if cur.char_lens.len() == MAX_RUN_CHARS {
                let start = base + i;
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
                let start = base + i + len;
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
        // empty Document, where the caret can still sit. A span ending
        // inside the Document ends with a line break, so has nothing left.
        if at_end || !cur.text.is_empty() || runs.is_empty() {
            runs.push(cur);
        }
        Self { runs, at_end }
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
        (at == offset && !run.ends_line() && ix + 1 == self.runs.len() && self.at_end)
            .then_some((ix, run.char_lens.len()))
    }

    /// The Document byte offset of AccessKit position (`run`, `index`), or
    /// `None` if there is no such position. Assistive technology sends
    /// these, so they are checked, not trusted. The end of a run is a
    /// position too (AccessKit's line and word ends use it): past a line
    /// break it is the next line's start.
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
        Some(off)
    }

    /// The runs before and after run `i` on the same line, if any: a line
    /// split into several runs must read as one line.
    pub(crate) fn on_line(&self, i: usize) -> (Option<usize>, Option<usize>) {
        let continues = |j: usize| self.runs.get(j).is_some_and(|r| !r.ends_line());
        let prev = (i > 0 && continues(i - 1)).then(|| i - 1);
        let next = (continues(i) && i + 1 < self.runs.len()).then_some(i + 1);
        (prev, next)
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

/// The lines `first..last` exposed around `caret`.
pub(crate) fn window_lines(buffer: &markaround_text::Buffer, caret: usize) -> (usize, usize) {
    let line = buffer.line_of(caret.min(buffer.len_bytes()));
    let first = (line / WINDOW_BLOCK).saturating_sub(2) * WINDOW_BLOCK;
    let last = (first + 5 * WINDOW_BLOCK).min(buffer.len_lines());
    (first, last)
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
        let runs = &self.runs.runs;
        // Keyed by Document offset, so a run keeps its node while the
        // window moves.
        let out: Vec<NodeId> = runs
            .iter()
            .map(|r| builder.synthetic_node_id(r.start))
            .collect();
        for (i, run) in runs.iter().enumerate() {
            let mut node = Node::new(Role::TextRun);
            node.set_value(run.text.clone());
            node.set_character_lengths(run.char_lens.clone());
            node.set_word_starts(run.word_starts.clone());
            let (prev, next) = self.runs.on_line(i);
            if let Some(p) = prev.and_then(|p| out.get(p)) {
                node.set_previous_on_line(*p);
            }
            if let Some(n) = next.and_then(|n| out.get(n)) {
                node.set_next_on_line(*n);
            }
            builder.push_child(out[i], node);
        }
        let parent = builder.parent_node();
        if self.read_only {
            parent.set_read_only();
        }
        // An anchor outside the window shows as a caret.
        let sel = self
            .runs
            .selection(self.anchor, self.caret)
            .or_else(|| self.runs.selection(self.caret, self.caret));
        if let Some((a, f)) = sel {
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

    impl DocumentRuns {
        fn full(text: &str) -> Self {
            Self::new(text, 0, true)
        }
    }

    fn joined(d: &DocumentRuns) -> String {
        d.runs.iter().map(|r| r.text.as_str()).collect()
    }

    #[test]
    fn lines_become_runs_ending_in_their_break() {
        let d = DocumentRuns::full("ab\r\ncd\nef");
        let texts: Vec<_> = d.runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["ab\r\n", "cd\n", "ef"]);
        // CRLF is one character of two bytes.
        assert_eq!(d.runs[0].char_lens, [1, 1, 2]);
        assert_eq!(d.runs[1].start, 4);
    }

    #[test]
    fn a_final_break_and_an_empty_document_leave_a_run_for_the_caret() {
        let d = DocumentRuns::full("a\n");
        assert_eq!(d.runs.len(), 2);
        assert_eq!(d.position(2), Some((1, 0)));
        let e = DocumentRuns::full("");
        assert_eq!(e.runs.len(), 1);
        assert_eq!(e.position(0), Some((0, 0)));
        assert_eq!(e.position(1), None);
    }

    #[test]
    fn a_caret_at_line_end_sits_on_the_break() {
        let d = DocumentRuns::full("ab\ncd");
        assert_eq!(d.position(2), Some((0, 2))); // before '\n'
        assert_eq!(d.position(3), Some((1, 0))); // start of "cd"
        assert_eq!(d.position(5), Some((1, 2))); // end of Document
                                                 // Found by the Neon review: AccessKit's line ends name the end of
                                                 // the run, past the break; that is the next line's start.
        assert_eq!(d.offset(0, 3), Some(3));
        assert_eq!(d.offset(1, 2), Some(5));
    }

    #[test]
    fn positions_inside_a_character_are_refused() {
        let d = DocumentRuns::full("é\r\nx");
        assert_eq!(d.position(1), None); // inside 'é'
        assert_eq!(d.position(3), None); // between \r and \n
        assert_eq!(d.position(2), Some((0, 1)));
        assert_eq!(d.offset(0, 9), None);
        assert_eq!(d.offset(7, 0), None);
    }

    #[test]
    fn long_lines_split_into_runs_of_at_most_255_characters() {
        let line = "word ".repeat(120); // 600 characters
        let d = DocumentRuns::full(&format!("{line}\nend"));
        assert!(d.runs.iter().all(|r| r.char_lens.len() <= MAX_RUN_CHARS));
        assert_eq!(d.runs.len(), 4);
        assert!(!d.runs[0].ends_line());
        // A soft split: the end of a run is the next run's start.
        assert_eq!(d.position(255), Some((1, 0)));
        assert_eq!(d.offset(0, 255), Some(255));
    }

    #[test]
    fn runs_of_one_line_are_linked_and_lines_are_not() {
        // Found by the Neon review: unlinked runs read as separate lines.
        let line = "x".repeat(300);
        let d = DocumentRuns::full(&format!("{line}\nab"));
        assert_eq!(d.runs.len(), 3);
        assert_eq!(d.on_line(0), (None, Some(1)));
        assert_eq!(d.on_line(1), (Some(0), None)); // ends with the break
        assert_eq!(d.on_line(2), (None, None));
    }

    #[test]
    fn only_a_window_of_lines_around_the_caret_is_exposed() {
        let text: String = (0..2000).map(|i| format!("line {i}\r\n")).collect();
        let b = markaround_text::Buffer::open(text.as_bytes()).unwrap();
        let full = DocumentRuns::full(&text);
        let caret = b.line_start(1000) + 2;
        let w = DocumentRuns::window(&b, caret);
        assert_eq!(window_lines(&b, caret), (256, 1536));
        assert_eq!(
            w.runs.len(),
            1280,
            "one run per line, no trailing empty run"
        );
        assert_eq!(w.runs[0].start, b.line_start(256));
        assert!(w.runs.last().unwrap().ends_line());
        // Inside the window, positions agree with the whole Document's;
        // outside it, there are none.
        let pos = |d: &DocumentRuns, o| d.position(o).map(|(r, i)| (d.runs[r].start, i));
        for o in [b.line_start(256), caret, b.line_end(1535)] {
            assert!(pos(&w, o).is_some());
            assert_eq!(pos(&w, o), pos(&full, o));
        }
        assert_eq!(w.position(b.line_start(255)), None);
        assert_eq!(w.position(b.line_start(1536)), None);
        // Near the end the window reaches the end, and the last line.
        let end = DocumentRuns::window(&b, b.len_bytes());
        assert_eq!(
            end.position(b.len_bytes()),
            full.position(b.len_bytes())
                .map(|(_, i)| (end.runs.len() - 1, i))
        );
        // A small Document is exposed whole.
        let small = markaround_text::Buffer::open(b"a\nb").unwrap();
        assert_eq!(DocumentRuns::window(&small, 0), DocumentRuns::full("a\nb"));
    }

    #[test]
    fn words_start_after_whitespace_and_at_a_change_of_kind() {
        let d = DocumentRuns::full("  **bold** text");
        // "  " is the line's leading word; then "**", "bold", "** ", "text".
        assert_eq!(d.runs[0].word_starts, [0, 2, 4, 8, 11]);
    }

    #[test]
    fn a_requested_selection_is_mapped_through_the_run_ids() {
        let d = DocumentRuns::full("ab\ncd");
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
            let d = DocumentRuns::full(&s);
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
