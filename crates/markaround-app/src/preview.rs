//! What one line looks like: the text to draw, its style runs, and how
//! display offsets map back to buffer offsets. In Live Preview, Markdown
//! syntax away from the caret is hidden or dimmed; in Source Mode a line is
//! drawn as it is. Pure logic, so it is tested without a window.

use markaround_syntax::decorate::{Decorations, Mark, Reveal, Span, Style};
use std::ops::Range;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(crate) struct RunStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub link: bool,
    /// Inline code: monospace on a tinted background.
    pub code: bool,
    /// Monospace without the tint (code blocks, math).
    pub mono: bool,
    /// Markdown syntax that is shown but de-emphasised.
    pub dim: bool,
    pub quote: bool,
}

/// A visible piece of the line: `len` bytes at line offset `buf` are drawn
/// at display offset `disp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seg {
    buf: usize,
    disp: usize,
    len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LineView {
    pub display: String,
    /// Consecutive runs covering `display`: (byte length, style).
    pub runs: Vec<(usize, RunStyle)>,
    segs: Vec<Seg>,
    buf_len: usize,
    /// Heading level, if the line is (part of) a heading.
    pub heading: Option<u8>,
    /// The line is inside a code block.
    pub code_block: bool,
    /// Drawn in the proportional prose font (Live Preview), not monospace.
    pub prose: bool,
}

/// The caret and selection, for deciding which syntax to reveal.
#[derive(Debug, Clone)]
pub(crate) struct Cursor {
    pub caret: usize,
    pub sel: Range<usize>,
}

impl LineView {
    /// The line as it is, in one plain run.
    pub(crate) fn source(text: &str) -> Self {
        Self {
            display: text.to_string(),
            runs: if text.is_empty() {
                vec![]
            } else {
                vec![(text.len(), RunStyle::default())]
            },
            segs: vec![Seg {
                buf: 0,
                disp: 0,
                len: text.len(),
            }],
            buf_len: text.len(),
            heading: None,
            code_block: false,
            prose: false,
        }
    }

    /// The line in Live Preview. `start` is its document offset; `decos`
    /// are the decorations of the blocks it belongs to.
    pub(crate) fn live(text: &str, start: usize, decos: &[&Decorations], cur: &Cursor) -> Self {
        let end = start + text.len();
        let on_line = cur.caret >= start && cur.caret <= end;
        let selected = |r: &Range<usize>| cur.sel.start < r.end && cur.sel.end > r.start;
        // A block prefix shows on the caret's line or where a selection
        // crosses it (so a selected prefix is visibly selected).
        let revealed = |m: &Mark| match &m.reveal {
            Reveal::Line => on_line || selected(&m.range),
            Reveal::Token(t) => (cur.caret >= t.start && cur.caret <= t.end) || selected(t),
        };
        let overlaps = |r: &Range<usize>| r.start < end && r.end > start;
        let covers = |r: &Range<usize>| overlaps(r) || (r.start <= start && r.end >= end);
        let mut spans: Vec<&Span> = vec![];
        let mut marks: Vec<(Range<usize>, bool)> = vec![];
        for d in decos {
            // Inline spans are short: binary-search the ones that can
            // reach this line. Block spans are few and may be long.
            let lo = d
                .spans
                .partition_point(|s| s.range.start + d.max_inline_len < start);
            let hi = d.spans.partition_point(|s| s.range.start <= end);
            spans.extend(
                d.spans
                    .get(lo..hi.max(lo))
                    .unwrap_or_default()
                    .iter()
                    .filter(|s| s.style.is_inline() && covers(&s.range)),
            );
            spans.extend(
                d.spans
                    .iter()
                    .filter(|s| !s.style.is_inline() && covers(&s.range)),
            );
            // Marks never cross a line break, so the line's marks are those
            // starting inside it.
            let lo = d.marks.partition_point(|m| m.range.start < start);
            let hi = d.marks.partition_point(|m| m.range.start < end);
            marks.extend(
                d.marks
                    .get(lo..hi.max(lo))
                    .unwrap_or_default()
                    .iter()
                    .map(|m| (m.range.clone(), m.hide && !revealed(m))),
            );
        }

        let mut heading = None;
        let mut code_block = false;
        for s in &spans {
            match s.style {
                Style::Heading(n) => heading = Some(n),
                Style::CodeBlock => code_block = true,
                _ => {}
            }
        }

        // Cut the line wherever a span or mark starts or ends.
        let mut cuts = vec![0, text.len()];
        let clip = |o: usize| o.clamp(start, end) - start;
        for s in &spans {
            cuts.extend([clip(s.range.start), clip(s.range.end)]);
        }
        for (r, _) in &marks {
            cuts.extend([clip(r.start), clip(r.end)]);
        }
        cuts.sort_unstable();
        cuts.dedup();
        // Decorations come from the same text, so cuts are char boundaries;
        // drop any that are not rather than split a char.
        cuts.retain(|&c| text.is_char_boundary(c));

        let mut v = Self {
            display: String::with_capacity(text.len()),
            runs: vec![],
            segs: vec![],
            buf_len: text.len(),
            heading,
            code_block,
            prose: true,
        };
        for w in cuts.windows(2) {
            let (a, b) = (w[0], w[1]);
            if a == b {
                continue;
            }
            let (da, db) = (start + a, start + b);
            let inside = |r: &Range<usize>| r.start <= da && db <= r.end;
            if marks.iter().any(|(r, hidden)| *hidden && inside(r)) {
                continue;
            }
            let mut st = RunStyle {
                dim: marks.iter().any(|(r, _)| inside(r)),
                ..RunStyle::default()
            };
            for s in spans.iter().filter(|s| inside(&s.range)) {
                match s.style {
                    Style::Strong => st.bold = true,
                    Style::Emphasis => st.italic = true,
                    Style::Strikethrough => st.strike = true,
                    Style::Link => st.link = true,
                    Style::Code => st.code = true,
                    Style::Math | Style::CodeBlock => st.mono = true,
                    Style::Quote => st.quote = true,
                    Style::Heading(_) => st.bold = true,
                }
            }
            let piece = text.get(a..b).unwrap_or("");
            v.segs.push(Seg {
                buf: a,
                disp: v.display.len(),
                len: b - a,
            });
            v.display.push_str(piece);
            match v.runs.last_mut() {
                Some((len, last)) if *last == st => *len += b - a,
                _ => v.runs.push((b - a, st)),
            }
        }
        v
    }

    /// Display offset of line offset `buf`. Hidden text collapses to the
    /// point where it was.
    pub(crate) fn disp_of(&self, buf: usize) -> usize {
        for s in &self.segs {
            if buf <= s.buf + s.len {
                return s.disp + buf.saturating_sub(s.buf);
            }
        }
        self.display.len()
    }

    /// Line offset of display offset `disp`. At a boundary with hidden text
    /// it is the earlier side; past the end it is the end of the line.
    pub(crate) fn buf_of(&self, disp: usize) -> usize {
        if disp >= self.display.len() {
            return self.buf_len;
        }
        for s in &self.segs {
            if disp <= s.disp + s.len {
                return s.buf + disp.saturating_sub(s.disp);
            }
        }
        self.buf_len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use markaround_syntax::decorate::decorate;

    fn view(text: &str, caret: usize) -> LineView {
        let d = decorate(text, 0);
        LineView::live(
            text,
            0,
            &[&d],
            &Cursor {
                caret,
                sel: caret..caret,
            },
        )
    }

    /// Like `view`, for the first line of a multi-line document whose caret
    /// is on another line.
    fn first_line(doc: &str) -> LineView {
        let d = decorate(doc, 0);
        let line = doc.lines().next().unwrap_or("");
        LineView::live(
            line,
            0,
            &[&d],
            &Cursor {
                caret: doc.len(),
                sel: doc.len()..doc.len(),
            },
        )
    }

    #[test]
    fn hides_delimiters_away_from_the_caret() {
        let v = view("a **b** c", 0);
        assert_eq!(v.display, "a b c");
        let bold: Vec<_> = v.runs.iter().map(|(l, s)| (*l, s.bold)).collect();
        assert_eq!(bold, [(2, false), (1, true), (2, false)]);
        // At either end of the token, or inside it, the syntax shows (dimmed).
        for caret in [2, 4, 7] {
            let v = view("a **b** c", caret);
            assert_eq!(v.display, "a **b** c");
            assert!(v.runs.iter().any(|(_, s)| s.dim && s.bold));
        }
    }

    #[test]
    fn a_selection_reveals_what_it_crosses() {
        let d = decorate("a **b** c", 0);
        let v = LineView::live(
            "a **b** c",
            0,
            &[&d],
            &Cursor {
                caret: 0,
                sel: 0..5,
            },
        );
        assert_eq!(v.display, "a **b** c");
    }

    #[test]
    fn a_selection_reveals_a_line_prefix_it_crosses() {
        // The line "# Title" follows "hello\n".
        let d = decorate("# Title", 6);
        // Caret on the previous line, selection reaching into `# `.
        let cur = Cursor {
            caret: 0,
            sel: 0..8,
        };
        assert_eq!(LineView::live("# Title", 6, &[&d], &cur).display, "# Title");
        let away = Cursor {
            caret: 0,
            sel: 0..0,
        };
        assert_eq!(LineView::live("# Title", 6, &[&d], &away).display, "Title");
    }

    #[test]
    fn maps_offsets_across_hidden_text() {
        let v = view("x [ab](u) y", 0);
        assert_eq!(v.display, "x ab y");
        assert_eq!(v.disp_of(0), 0);
        assert_eq!(v.disp_of(2), 2); // the hidden `[` collapses
        assert_eq!(v.disp_of(3), 2);
        assert_eq!(v.disp_of(4), 3);
        assert_eq!(v.disp_of(9), 4);
        assert_eq!(v.disp_of(11), 6);
        assert_eq!(v.buf_of(2), 2);
        assert_eq!(v.buf_of(3), 4);
        assert_eq!(v.buf_of(4), 5);
        assert_eq!(v.buf_of(6), 11);
        assert_eq!(v.buf_of(99), 11);
        // Every display offset round-trips.
        for d in 0..=v.display.len() {
            assert_eq!(v.disp_of(v.buf_of(d)), d);
        }
    }

    #[test]
    fn block_prefixes_reveal_on_the_caret_line() {
        let v = first_line("# Title\n\npara\n");
        assert_eq!(v.display, "Title");
        assert_eq!(v.heading, Some(1));
        assert_eq!(view("# Title", 3).display, "# Title");
        let q = first_line("> quoted\n\npara\n");
        assert_eq!(q.display, "> quoted");
        assert!(q.runs[0].1.dim);
    }

    #[test]
    fn code_block_lines_are_mono() {
        let doc = "```\nlet x;\n```\n";
        let d = decorate(doc, 0);
        let cur = Cursor {
            caret: doc.len(),
            sel: doc.len()..doc.len(),
        };
        let v = LineView::live("let x;", 4, &[&d], &cur);
        assert!(v.code_block);
        assert!(v.runs.iter().all(|(_, s)| s.mono));
    }

    #[test]
    fn source_view_is_identity() {
        let v = LineView::source("**a**");
        assert_eq!(v.display, "**a**");
        assert_eq!(v.buf_of(3), 3);
        assert_eq!(v.disp_of(5), 5);
        assert!(LineView::source("").runs.is_empty());
    }

    #[test]
    fn unicode_and_empty_lines() {
        let v = view("é **ü** ö", 0);
        assert_eq!(v.display, "é ü ö");
        assert_eq!(v.buf_of(3), 3); // before the hidden `**`
        assert_eq!(v.buf_of(5), 7); // after ü, before the closing `**`
        let e = view("", 0);
        assert_eq!(e.display, "");
        assert_eq!(e.buf_of(0), 0);
        assert_eq!(e.disp_of(0), 0);
    }

    use proptest::prelude::*;

    fn piece() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![
            "# ", "text", " ", "é", "😀", "\n", "\r\n", "\n\n", "- ", "> ", "**", "*", "_", "~~",
            "`", "```\n", "[", "](u)", "<", ">", "$", "===\n", "    ",
        ])
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(2000)
        ))]
        #[test]
        fn every_line_maps_consistently(
            parts in prop::collection::vec(piece(), 0..25),
            caret_at in 0usize..200,
        ) {
            let doc: String = parts.concat();
            let d = decorate(&doc, 0);
            let mut caret = caret_at % (doc.len() + 1);
            while !doc.is_char_boundary(caret) {
                caret -= 1;
            }
            let cur = Cursor { caret, sel: caret..caret };
            let mut start = 0;
            for line in doc.split_inclusive('\n') {
                let text = line.trim_end_matches(['\r', '\n']);
                let v = LineView::live(text, start, &[&d], &cur);
                prop_assert_eq!(v.runs.iter().map(|r| r.0).sum::<usize>(), v.display.len());
                // Visible text is the line's text with whole pieces removed.
                prop_assert!(v.display.len() <= text.len());
                for di in (0..=v.display.len()).filter(|&i| v.display.is_char_boundary(i)) {
                    let b = v.buf_of(di);
                    prop_assert!(text.is_char_boundary(b), "{:?} {}", text, b);
                    prop_assert_eq!(v.disp_of(b), di);
                }
                for bi in (0..=text.len()).filter(|&i| text.is_char_boundary(i)) {
                    prop_assert!(v.display.is_char_boundary(v.disp_of(bi)));
                }
                start += line.len();
            }
        }
    }
}
