//! Live Preview decorations for one top-level block: which byte ranges are
//! styled, and which are Markdown syntax (delimiters and block prefixes) to
//! hide or dim until the caret reaches them. Everything comes from
//! pulldown-cmark's offsets (ADR-0003); nothing here changes the text.

use crate::dialect_options;
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    Strong,
    Emphasis,
    Strikethrough,
    /// Inline code.
    Code,
    Link,
    Math,
    Heading(u8),
    Quote,
    /// A fenced or indented code block.
    CodeBlock,
}

/// A styled byte range. Ranges nest (bold inside a link inside a heading).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub style: Style,
}

/// When a mark's syntax is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reveal {
    /// When the caret is inside (or at either end of) this token, or a
    /// selection overlaps it.
    Token(Range<usize>),
    /// When the caret is on the mark's line (block prefixes).
    Line,
}

/// Markdown syntax that Live Preview hides or dims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub range: Range<usize>,
    pub reveal: Reveal,
    /// Hidden when not revealed; otherwise only dimmed.
    pub hide: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decorations {
    pub spans: Vec<Span>,
    pub marks: Vec<Mark>,
}

struct Frame {
    range: Range<usize>,
    /// The extent of the frame's children, once one is seen.
    inner: Option<Range<usize>>,
}

fn widen(inner: &mut Option<Range<usize>>, r: &Range<usize>) {
    *inner = Some(match inner.take() {
        Some(i) => i.start.min(r.start)..i.end.max(r.end),
        None => r.clone(),
    });
}

/// `r` without line terminators at either end.
fn trim_newlines(text: &str, r: Range<usize>) -> Range<usize> {
    let s = text.get(r.clone()).unwrap_or("");
    let lead = s.len() - s.trim_start_matches(['\r', '\n']).len();
    let trail = s.len() - s.trim_end_matches(['\r', '\n']).len();
    let (a, b) = (r.start + lead, r.end.saturating_sub(trail));
    a..b.max(a)
}

/// Runs of `c` at the start and end of `r` (backticks of a code span, the
/// dollars of inline math).
fn delimiter_runs(text: &str, r: &Range<usize>, c: char) -> (Range<usize>, Range<usize>) {
    let s = text.get(r.clone()).unwrap_or("");
    let lead = s.len() - s.trim_start_matches(c).len();
    let trail = (s.len() - s.trim_end_matches(c).len()).min(s.len() - lead);
    (r.start..r.start + lead, r.end - trail..r.end)
}

/// Decorate `text`, one top-level block, whose first byte is at `base` in
/// the document. Returned ranges are document offsets.
///
/// The block is parsed alone, so reference links defined elsewhere in the
/// document render as plain text.
pub fn decorate(text: &str, base: usize) -> Decorations {
    let mut d = Decorations::default();
    let mut stack: Vec<Frame> = vec![];
    let mut quote_depth = 0usize;
    let inline = |d: &mut Decorations, range: Range<usize>, token: &Range<usize>| {
        push_split(text, d, range, Reveal::Token(token.clone()), true);
    };
    let line_mark = |d: &mut Decorations, range: Range<usize>, hide: bool| {
        push_split(text, d, range, Reveal::Line, hide);
    };
    for (ev, r) in Parser::new_ext(text, dialect_options()).into_offset_iter() {
        // Every event widens its parent's child extent. An End event's
        // frame is its own, so it widens the frame below once popped.
        if !matches!(ev, Event::End(_)) {
            if let Some(parent) = stack.last_mut() {
                widen(&mut parent.inner, &r);
            }
        }
        match ev {
            Event::Start(tag) => {
                if let Tag::BlockQuote(_) = tag {
                    // The outermost quote's scan covers nested markers.
                    if quote_depth == 0 {
                        quote_marks(text, &r, &mut d.marks);
                    }
                    quote_depth += 1;
                }
                stack.push(Frame {
                    range: r,
                    inner: None,
                });
            }
            Event::End(end) => {
                let Some(f) = stack.pop() else { continue };
                if let Some(parent) = stack.last_mut() {
                    widen(&mut parent.inner, &f.range);
                }
                if let TagEnd::BlockQuote(_) = end {
                    quote_depth = quote_depth.saturating_sub(1);
                }
                let r = f.range;
                let style = match end {
                    TagEnd::Strong => Some(Style::Strong),
                    TagEnd::Emphasis => Some(Style::Emphasis),
                    TagEnd::Strikethrough => Some(Style::Strikethrough),
                    TagEnd::Link => Some(Style::Link),
                    TagEnd::Heading(level) => Some(Style::Heading(level as u8)),
                    TagEnd::BlockQuote(_) => Some(Style::Quote),
                    TagEnd::CodeBlock => Some(Style::CodeBlock),
                    _ => None,
                };
                if let Some(style) = style {
                    d.spans.push(Span {
                        range: r.clone(),
                        style,
                    });
                }
                let Some(inner) = f.inner else { continue };
                match end {
                    TagEnd::Strong | TagEnd::Emphasis | TagEnd::Strikethrough | TagEnd::Link => {
                        inline(&mut d, r.start..inner.start, &r);
                        inline(&mut d, inner.end..r.end, &r);
                    }
                    TagEnd::Heading(_) => {
                        // `# ` before the text; closing `#`s or a setext
                        // underline after it.
                        line_mark(&mut d, trim_newlines(text, r.start..inner.start), true);
                        let after = trim_newlines(text, inner.end..r.end);
                        let setext = text
                            .get(inner.end..after.end)
                            .is_some_and(|s| s.contains('\n') || s.contains('\r'));
                        let after = if setext {
                            trim_newlines(text, after)
                        } else {
                            after
                        };
                        line_mark(&mut d, after, !setext);
                    }
                    TagEnd::CodeBlock => {
                        // Dim the fence lines of a fenced block.
                        let fenced = text
                            .get(r.clone())
                            .is_some_and(|s| s.trim_start().starts_with(['`', '~']));
                        if fenced {
                            line_mark(&mut d, trim_newlines(text, r.start..inner.start), false);
                            line_mark(&mut d, trim_newlines(text, inner.end..r.end), false);
                        }
                    }
                    _ => {}
                }
            }
            Event::Code(_) => {
                d.spans.push(Span {
                    range: r.clone(),
                    style: Style::Code,
                });
                let (a, b) = delimiter_runs(text, &r, '`');
                inline(&mut d, a, &r);
                inline(&mut d, b, &r);
            }
            Event::InlineMath(_) => {
                d.spans.push(Span {
                    range: r.clone(),
                    style: Style::Math,
                });
                let (a, b) = delimiter_runs(text, &r, '$');
                inline(&mut d, a, &r);
                inline(&mut d, b, &r);
            }
            Event::DisplayMath(_) => d.spans.push(Span {
                range: r,
                style: Style::Math,
            }),
            _ => {}
        }
    }
    for s in &mut d.spans {
        s.range = s.range.start + base..s.range.end + base;
    }
    for m in &mut d.marks {
        m.range = m.range.start + base..m.range.end + base;
        if let Reveal::Token(t) = &mut m.reveal {
            *t = t.start + base..t.end + base;
        }
    }
    d.marks.sort_by_key(|m| m.range.start);
    d
}

/// Push a mark for each line's part of `range`, without line terminators:
/// the canvas draws one line at a time, and a line break is never hidden.
fn push_split(text: &str, d: &mut Decorations, range: Range<usize>, reveal: Reveal, hide: bool) {
    let Some(s) = text.get(range.clone()) else {
        return;
    };
    let mut at = range.start;
    for piece in s.split(['\r', '\n']) {
        if !piece.is_empty() {
            d.marks.push(Mark {
                range: at..at + piece.len(),
                reveal: reveal.clone(),
                hide,
            });
        }
        at += piece.len() + 1;
    }
}

/// The `>` markers (and one following space) on each line of a block quote,
/// nested ones included. Lazy continuation lines have none.
fn quote_marks(text: &str, r: &Range<usize>, out: &mut Vec<Mark>) {
    let Some(s) = text.get(r.clone()) else { return };
    let mut line_start = r.start;
    for line in s.split_inclusive('\n') {
        let b = line.as_bytes();
        let mut i = 0;
        let mut end = None;
        loop {
            let mut j = i;
            while j < b.len() && j - i < 3 && b[j] == b' ' {
                j += 1;
            }
            if b.get(j) != Some(&b'>') {
                break;
            }
            j += 1;
            if b.get(j) == Some(&b' ') {
                j += 1;
            }
            i = j;
            end = Some(j);
        }
        if let Some(e) = end {
            let range = line_start..line_start + e;
            out.push(Mark {
                range,
                reveal: Reveal::Line,
                hide: false,
            });
        }
        line_start += line.len();
    }
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;

    fn hidden(t: &str) -> Vec<&str> {
        decorate(t, 0)
            .marks
            .iter()
            .filter(|m| m.hide)
            .map(|m| &t[m.range.clone()])
            .collect()
    }

    fn styles(t: &str) -> Vec<(Style, &str)> {
        decorate(t, 0)
            .spans
            .iter()
            .map(|s| (s.style, &t[s.range.clone()]))
            .collect()
    }

    #[test]
    fn inline_delimiters_are_hidden_marks() {
        assert_eq!(hidden("a **b** c"), ["**", "**"]);
        assert_eq!(hidden("*i* and ~~s~~"), ["*", "*", "~~", "~~"]);
        assert_eq!(hidden("`` co`de ``"), ["``", "``"]);
        assert_eq!(hidden("[label](http://x)"), ["[", "](http://x)"]);
        assert_eq!(hidden("<http://x>"), ["<", ">"]);
        assert_eq!(hidden("$x^2$"), ["$", "$"]);
        assert_eq!(hidden("***both***").len(), 4);
    }

    #[test]
    fn marks_reveal_with_their_token() {
        let d = decorate("x **b** y", 10);
        assert_eq!(d.marks[0].range, 12..14);
        assert_eq!(d.marks[0].reveal, Reveal::Token(12..17));
        assert_eq!(d.marks[1].range, 15..17);
    }

    #[test]
    fn spans_nest() {
        assert_eq!(
            styles("[**b**](u)"),
            [(Style::Strong, "**b**"), (Style::Link, "[**b**](u)")]
        );
    }

    #[test]
    fn headings() {
        let d = decorate("## Title ##\n", 0);
        assert_eq!(d.spans[0].style, Style::Heading(2));
        let m: Vec<_> = d.marks.iter().map(|m| (m.range.clone(), m.hide)).collect();
        assert_eq!(m, [(0..3, true), (8..11, true)]);
        assert_eq!(d.marks[0].reveal, Reveal::Line);
        // Setext: the underline is dimmed, not hidden.
        let t = "Title\r\n=====\r\n";
        let d = decorate(t, 0);
        assert_eq!(d.spans[0].style, Style::Heading(1));
        assert_eq!(d.marks.len(), 1);
        assert_eq!(&t[d.marks[0].range.clone()], "=====");
        assert!(!d.marks[0].hide);
    }

    #[test]
    fn quote_markers_are_dimmed() {
        let t = "> a\n> > b\nlazy\n";
        let d = decorate(t, 0);
        let m: Vec<_> = d.marks.iter().map(|m| &t[m.range.clone()]).collect();
        assert_eq!(m, ["> ", "> > "]);
        assert!(d.marks.iter().all(|m| !m.hide && m.reveal == Reveal::Line));
        assert!(d.spans.iter().any(|s| s.style == Style::Quote));
    }

    #[test]
    fn code_fences_are_dimmed() {
        let t = "```rust\nlet x = 1;\n```\n";
        let d = decorate(t, 0);
        let m: Vec<_> = d.marks.iter().map(|m| &t[m.range.clone()]).collect();
        assert_eq!(m, ["```rust", "```"]);
        assert_eq!(d.spans[0].style, Style::CodeBlock);
        // Delimiters inside code are text, not syntax.
        assert!(decorate("```\n**x**\n```\n", 0)
            .spans
            .iter()
            .all(|s| s.style == Style::CodeBlock));
    }

    #[test]
    fn marks_never_split_chars() {
        for t in ["**é**", "`é`", "# é", "> é", "[é](é)", "~~é~~", "$é$"] {
            for m in decorate(t, 0).marks {
                assert!(t.is_char_boundary(m.range.start) && t.is_char_boundary(m.range.end));
            }
        }
    }

    use proptest::prelude::*;

    fn piece() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![
            "# ", "## ", "text", " ", "é", "😀", "\n", "\r\n", "\n\n", "- ", "> ", "1. ", "**",
            "*", "_", "__", "~~", "`", "``", "```\n", "~~~\n", "[", "]", "(", ")", "<", ">", "$",
            "$$", "\\", "===\n", "---\n", "    ", "|", "!", "http://x",
        ])
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(3000)
        ))]
        #[test]
        fn decorations_stay_in_the_text(parts in prop::collection::vec(piece(), 0..30), base in 0usize..5) {
            let t: String = parts.concat();
            let d = decorate(&t, base);
            let ok = |r: &Range<usize>| {
                r.start >= base && r.start <= r.end && r.end <= base + t.len()
                    && t.is_char_boundary(r.start - base) && t.is_char_boundary(r.end - base)
            };
            for s in &d.spans {
                prop_assert!(ok(&s.range), "span {:?} in {:?}", s, t);
            }
            for m in &d.marks {
                prop_assert!(ok(&m.range), "mark {:?} in {:?}", m, t);
                if let Reveal::Token(tok) = &m.reveal {
                    prop_assert!(ok(tok) && tok.start <= m.range.start && m.range.end <= tok.end);
                }
                // A mark never spans a line break.
                prop_assert!(!t[m.range.start - base..m.range.end - base].contains(['\n', '\r']));
            }
        }
    }
}
