//! What one line looks like: the text to draw, its style runs, and how
//! display offsets map back to buffer offsets. In Live Preview, Markdown
//! syntax away from the caret is hidden or dimmed; in Source Mode a line is
//! drawn as it is, coloured. Pure logic, so it is tested without a window.

use crate::math::Spot;
use crate::tables::{RowKind, TableRow};
use markaround_highlight::Role;
use markaround_syntax::decorate::{Alert, Decorations, Glyph, Mark, Reveal, Span, Style};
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
    /// A bullet glyph standing in for a list marker.
    pub bullet: bool,
    /// An alert's label, in the alert's colour.
    pub alert: Option<Alert>,
    /// An inline image's chip: its picture sign and alt text.
    pub image: bool,
    /// A footnote's label.
    pub note: bool,
    /// The character a picture of math stands for ([`MATH_TEXT`]).
    pub math: bool,
    /// Highlighted code's role, for its colour.
    pub syntax: Option<Role>,
}

/// The raised digits a footnote's number is drawn in.
const RAISED: [&str; 10] = [
    "\u{2070}", "\u{b9}", "\u{b2}", "\u{b3}", "\u{2074}", "\u{2075}", "\u{2076}", "\u{2077}",
    "\u{2078}", "\u{2079}",
];

/// What a task checkbox's `[ ]` is drawn as: a box over a placeholder.
pub(crate) const CHECKBOX_TEXT: &str = "\u{2003}";
pub(crate) const BULLET_TEXT: &str = "\u{2022}";
/// The picture sign an inline image's chip starts with, for its `![`.
pub(crate) const IMAGE_TEXT: &str = "\u{25A3}";

/// What math drawn in a line stands as in its display: one character that is
/// a word of its own, made as wide as the picture drawn over it
/// (`canvas/shape.rs`).
pub(crate) const MATH_TEXT: &str = "\u{FFFC}";

/// A picture of math on a line, and the display offset of its
/// [`MATH_TEXT`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MathAt {
    pub disp: usize,
    pub picture: std::rc::Rc<crate::math::Picture>,
}

/// What a line break in a table cell (`<br>`) stands as in a line's
/// display. A cell's rows are cut there (`LineView::breaks`), so it is only
/// seen when the table is shown as text.
pub(crate) const BREAK_TEXT: &str = "\u{21B5}";

/// A task checkbox drawn on the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Task {
    /// Where the box is drawn, in display offsets.
    pub disp: Range<usize>,
    /// The `[ ]` or `[x]`, in line offsets.
    pub buf: Range<usize>,
    pub checked: bool,
}

/// A visible piece of the line: `len` bytes at line offset `buf` are drawn
/// at display offset `disp`, as themselves, or as a glyph `disp_len` bytes
/// long. A glyph is one char, so no display offset falls inside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Seg {
    buf: usize,
    disp: usize,
    len: usize,
    disp_len: usize,
    /// Drawn as a glyph, which maps as one unit. (A glyph's length may
    /// equal its text's: `[ ]` and the checkbox placeholder are both three
    /// bytes.)
    glyph: bool,
}

impl Seg {
    fn glyph(&self) -> bool {
        self.glyph
    }
}

/// How a mark is drawn on this line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Show {
    /// As text, dimmed.
    Dim,
    Hidden,
    Glyph(Glyph),
    /// As the picture of the math of this index.
    Math(usize),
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
    /// The block quotes holding the line, outermost first (a bar each).
    pub quotes: Vec<Option<Alert>>,
    /// The line is a thematic break, drawn as a rule.
    pub rule: bool,
    pub tasks: Vec<Task>,
    /// Where each line break in a table cell is, a [`BREAK_TEXT`] in
    /// display offsets.
    pub breaks: Vec<usize>,
    /// A line of a table drawn as a grid (Live Preview, away from the
    /// caret): its cells, in display offsets.
    pub table: Option<TableRow>,
    /// The line is in a fenced code block (Live Preview, Reading Mode).
    pub fence: Option<FenceRow>,
    /// The line's inline syntax (Live Preview): each mark of a token, and
    /// the token, in line offsets. A token reaching past the line is None:
    /// it is never deleted whole from here (`deletion`).
    syntax: Vec<(Range<usize>, Option<Range<usize>>)>,
    /// The marks of tokens reaching past the line, in line offsets, with
    /// each token in document offsets.
    crossing: Vec<(Range<usize>, Range<usize>)>,
    /// What a lazy continuation line of a list item is indented by, to
    /// start under the item's text: as wide as this text, as prose.
    pub lead: String,
    /// The math drawn in the line, in order.
    pub maths: Vec<MathAt>,
    /// The pictures of math reaching past the line: what each stands for
    /// here, in line offsets, and all of it, in document offsets.
    math_reach: Vec<(Range<usize>, Range<usize>)>,
}

/// What deleting a drawn range of a line takes (`LineView::deletion`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Deletion {
    /// Line ranges, sorted and disjoint.
    pub bytes: Vec<Range<usize>>,
    /// Tokens reaching past the line (document offsets) one of whose
    /// shown delimiters goes: their delimiters on other lines go too.
    pub partners: Vec<Range<usize>>,
    /// Math reaching past the line whose picture goes: all of it goes
    /// (document offsets).
    pub whole: Vec<Range<usize>>,
}

/// A line of a fenced code block, fences included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FenceRow {
    /// The block, from its opening fence to the end of its closing one,
    /// in document offsets.
    pub block: Range<usize>,
    /// The line holds the opening fence: it is the block's header row,
    /// where its copy button is.
    pub header: bool,
    /// The language badge drawn on the header row in place of the hidden
    /// fence: the first word of the info string. Front Matter's (`YAML`,
    /// `TOML`) is drawn after its fence, which never hides.
    pub badge: Option<String>,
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
                disp_len: text.len(),
                glyph: false,
            }],
            buf_len: text.len(),
            heading: None,
            code_block: false,
            prose: false,
            quotes: vec![],
            rule: false,
            tasks: vec![],
            breaks: vec![],
            table: None,
            fence: None,
            syntax: vec![],
            crossing: vec![],
            lead: String::new(),
            maths: vec![],
            math_reach: vec![],
        }
    }

    /// The line in Source Mode, its Markdown coloured: every byte shows as
    /// itself, and what Live Preview would style or hide is told apart by
    /// colour and weight alone. `start` is the line's document offset;
    /// `decos` are the decorations of the blocks it belongs to.
    pub(crate) fn source_styled(text: &str, start: usize, decos: &[&Decorations]) -> Self {
        let mut v = Self::source(text);
        // All of it selected, so that every mark shows as text.
        let all = Cursor {
            caret: start,
            sel: 0..usize::MAX,
        };
        let live = Self::live(text, start, decos, &all);
        if live.display != text {
            return v;
        }
        v.runs = live
            .runs
            .into_iter()
            .map(|(len, st)| {
                // A chip is Live Preview's: here the alt text is text.
                (len, RunStyle { image: false, ..st })
            })
            .collect();
        // Colours from the code's palette: prose has none of its own.
        let end = start + text.len();
        let on_line = |s: &Span| {
            let (a, b) = (s.range.start.max(start), s.range.end.min(end));
            (a < b).then(|| a - start..b - start)
        };
        let mut roles: Vec<(Range<usize>, Role)> = vec![];
        let mut headings = vec![];
        for d in decos {
            // As `live` finds them.
            let lo = d
                .spans
                .partition_point(|s| s.range.start + d.max_inline_len < start);
            let hi = d.spans.partition_point(|s| s.range.start <= end);
            for s in d.spans.get(lo..hi.max(lo)).unwrap_or_default() {
                let role = match s.style {
                    Style::Math => Role::String,
                    Style::ListNumber => Role::Punctuation,
                    _ => continue,
                };
                roles.extend(on_line(s).map(|r| (r, role)));
            }
            let heading = |s: &&Span| matches!(s.style, Style::Heading(_));
            headings.extend(d.spans.iter().filter(heading).filter_map(on_line));
        }
        roles.sort_by_key(|r| r.0.start);
        // A heading's colour goes around what has its own.
        let inner = roles.clone();
        for h in headings {
            let mut at = h.start;
            for (r, _) in &inner {
                if r.start < h.end && r.end > at {
                    if r.start > at {
                        roles.push((at..r.start, Role::Constant));
                    }
                    at = r.end;
                }
            }
            if at < h.end {
                roles.push((at..h.end, Role::Constant));
            }
        }
        roles.sort_by_key(|r| r.0.start);
        v.apply_syntax(&roles);
        v
    }

    /// Tell a table's row apart in Source Mode: its pipes, or the whole of
    /// its delimiter row, dimmed, and its header bold.
    pub(crate) fn style_table_source(&mut self, row: RowKind) {
        let mut runs: Vec<(usize, RunStyle)> = vec![];
        let mut push = |len: usize, st: RunStyle| match runs.last_mut() {
            Some((l, last)) if *last == st => *l += len,
            _ => runs.push((len, st)),
        };
        // The style at each byte, by run; a pipe after an odd number of
        // backslashes is text in its cell.
        let mut styles = self
            .runs
            .iter()
            .flat_map(|&(len, st)| std::iter::repeat_n(st, len));
        let mut slashes = 0;
        for b in self.display.bytes() {
            let Some(mut st) = styles.next() else { break };
            st.bold |= row == RowKind::Header;
            st.dim |= row == RowKind::Delimiter || (b == b'|' && slashes % 2 == 0);
            slashes = if b == b'\\' { slashes + 1 } else { 0 };
            push(1, st);
        }
        self.runs = runs;
    }

    /// The line in Live Preview. `start` is its document offset; `decos`
    /// are the decorations of the blocks it belongs to.
    pub(crate) fn live(text: &str, start: usize, decos: &[&Decorations], cur: &Cursor) -> Self {
        Self::live_with(text, start, decos, cur, &[])
    }

    /// [`Self::live`], with `maths` shown as pictures.
    pub(crate) fn live_with(
        text: &str,
        start: usize,
        decos: &[&Decorations],
        cur: &Cursor,
        maths: &[Spot],
    ) -> Self {
        let end = start + text.len();
        let on_line = cur.caret >= start && cur.caret <= end;
        let selected = |r: &Range<usize>| cur.sel.start < r.end && cur.sel.end > r.start;
        // A block prefix shows on the caret's line or where a selection
        // crosses it (so a selected prefix is visibly selected).
        let revealed = |m: &Mark| match &m.reveal {
            Reveal::Line => on_line || selected(&m.range),
            Reveal::Token(t) | Reveal::Block(t) => {
                (cur.caret >= t.start && cur.caret <= t.end) || selected(t)
            }
        };
        let overlaps = |r: &Range<usize>| r.start < end && r.end > start;
        let covers = |r: &Range<usize>| overlaps(r) || (r.start <= start && r.end >= end);
        let mut spans: Vec<&Span> = vec![];
        let mut marks: Vec<(Range<usize>, Show)> = vec![];
        let mut fence = None;
        let mut syntax = vec![];
        let mut crossing = vec![];
        let mut lead = String::new();
        for d in decos {
            if let Ok(i) = d.lazy.binary_search_by_key(&start, |l| l.start) {
                // As the item's own line draws them.
                lead = d.lazy[i]
                    .lead
                    .replace("[ ]", CHECKBOX_TEXT)
                    .replace(['-', '*', '+'], BULLET_TEXT);
            }
            if let Some(f) = d.fences.iter().find(|f| covers(&f.range)) {
                let header = f.open.start >= start && f.open.start <= end;
                let shown = f.holds(cur.caret, &cur.sel);
                fence = Some(FenceRow {
                    block: f.range.clone(),
                    header,
                    // Front Matter's fences always show, and so does its
                    // badge.
                    badge: f
                        .lang
                        .clone()
                        .filter(|_| header && (f.front_matter || !shown)),
                });
            }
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
            // A raised digit is a label's text, not syntax.
            let raised = |m: &&Mark| matches!(m.glyph, Some(Glyph::Raised(_)));
            for m in d.marks.get(lo..hi.max(lo)).unwrap_or_default() {
                if raised(&m) {
                    continue;
                }
                if let Reveal::Token(t) = &m.reveal {
                    let token =
                        (t.start >= start && t.end <= end).then(|| t.start - start..t.end - start);
                    let r = m.range.start - start..m.range.end.min(end) - start;
                    if token.is_none() {
                        crossing.push((r.clone(), t.clone()));
                    }
                    syntax.push((r, token));
                }
            }
            marks.extend(
                d.marks
                    .get(lo..hi.max(lo))
                    .unwrap_or_default()
                    .iter()
                    .filter(|m| !(raised(m) && revealed(m)))
                    .map(|m| {
                        let show = match (revealed(m), m.glyph) {
                            (true, _) => Show::Dim,
                            (false, Some(g)) => Show::Glyph(g),
                            (false, None) if m.hide => Show::Hidden,
                            (false, None) => Show::Dim,
                        };
                        (m.range.clone(), show)
                    }),
            );
        }

        // Before any other mark in it, such as an escaped pipe's `\`. Math
        // over several lines is drawn on its first, and its others hide.
        let math = maths.iter().enumerate().filter(|(_, m)| overlaps(&m.range));
        let math = math.map(|(i, m)| {
            let r = m.range.start.max(start)..m.range.end.min(end);
            let first = m.range.start >= start && m.picture.is_some();
            (r, if first { Show::Math(i) } else { Show::Hidden })
        });
        marks.splice(0..0, math);

        let mut heading = None;
        let mut code_block = false;
        let mut rule = false;
        let mut quotes: Vec<(usize, Option<Alert>)> = vec![];
        for s in &spans {
            match s.style {
                Style::Heading(n) => heading = Some(n),
                Style::CodeBlock => code_block = true,
                // Only away from the caret: there the `---` is hidden.
                // Selected, its `---` is revealed: no rule over the text.
                Style::Rule => rule = !on_line && !selected(&s.range),
                Style::Quote(kind) => quotes.push((s.range.start, kind)),
                _ => {}
            }
        }
        // Outer quotes start first (nested ones start later).
        quotes.sort_by_key(|q| q.0);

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
            quotes: quotes.into_iter().map(|q| q.1).collect(),
            rule,
            tasks: vec![],
            breaks: vec![],
            table: None,
            fence,
            syntax,
            crossing,
            lead,
            maths: vec![],
            math_reach: vec![],
        };
        for w in cuts.windows(2) {
            let (a, b) = (w[0], w[1]);
            if a == b {
                continue;
            }
            let (da, db) = (start + a, start + b);
            let inside = |r: &Range<usize>| r.start <= da && db <= r.end;
            // A mark inside a revealed, larger one (an escaped pipe's `\`
            // in a link's URL) shows with it.
            let revealed_around = |r: &Range<usize>| {
                marks.iter().any(|(o, show)| {
                    *show == Show::Dim && o.start <= r.start && r.end <= o.end && o.len() > r.len()
                })
            };
            let show = marks
                .iter()
                .filter(|(r, _)| inside(r))
                .find(|m| m.1 != Show::Dim && !revealed_around(&m.0));
            if show.is_some_and(|m| m.1 == Show::Hidden) {
                continue;
            }
            if let Some(&(ref r, Show::Math(i))) = show {
                // One picture, whatever spans cut its source.
                if let Some(p) = maths[i].picture.as_ref().filter(|_| da == r.start) {
                    v.maths.push(MathAt {
                        disp: v.display.len(),
                        picture: p.clone(),
                    });
                    let st = RunStyle {
                        math: true,
                        ..RunStyle::default()
                    };
                    v.push(a, r.end - start, MATH_TEXT, st, true);
                    if maths[i].range.end > end {
                        let here = a..r.end - start;
                        v.math_reach.push((here, maths[i].range.clone()));
                    }
                }
                continue;
            }
            if let Some(&(ref r, Show::Glyph(g))) = show {
                // A glyph stands for its whole mark, drawn from the mark's
                // first piece; any later piece (should a span cut the
                // mark) is part of it.
                if da != r.start {
                    continue;
                }
                let b = r.end.min(end) - start;
                let (glyph, st) = match g {
                    Glyph::Bullet => (
                        BULLET_TEXT,
                        RunStyle {
                            bullet: true,
                            ..RunStyle::default()
                        },
                    ),
                    Glyph::Checkbox { checked } => {
                        v.tasks.push(Task {
                            disp: v.display.len()..v.display.len() + CHECKBOX_TEXT.len(),
                            buf: a..b,
                            checked,
                        });
                        (CHECKBOX_TEXT, RunStyle::default())
                    }
                    Glyph::Break => {
                        v.breaks.push(v.display.len());
                        (
                            BREAK_TEXT,
                            RunStyle {
                                dim: true,
                                ..RunStyle::default()
                            },
                        )
                    }
                    Glyph::Raised(n) => (
                        RAISED[usize::from(n) % RAISED.len()],
                        RunStyle {
                            note: true,
                            ..RunStyle::default()
                        },
                    ),
                    Glyph::Image => (
                        IMAGE_TEXT,
                        RunStyle {
                            image: true,
                            ..RunStyle::default()
                        },
                    ),
                };
                v.push(a, b, glyph, st, true);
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
                    Style::Quote(_) => st.quote = true,
                    Style::Heading(_) => st.bold = true,
                    Style::AlertLabel(kind) => {
                        st.bold = true;
                        st.alert = Some(kind);
                    }
                    Style::ImageAlt => st.image = true,
                    Style::Note => st.note = true,
                    // Source Mode's (`source_styled`).
                    Style::ListNumber | Style::Rule => {}
                }
            }
            v.push(a, b, text.get(a..b).unwrap_or(""), st, false);
        }
        v
    }

    /// Colour the code at line ranges `hl` (sorted, disjoint) with their
    /// roles. Text drawn as a glyph, or hidden, keeps its look; ranges past
    /// the line or off char boundaries are ignored.
    pub(crate) fn apply_syntax(&mut self, hl: &[(Range<usize>, Role)]) {
        // Each highlight's display ranges, from the segments it covers.
        let mut disp: Vec<(Range<usize>, Role)> = vec![];
        for (r, role) in hl {
            if r.end > self.buf_len {
                continue;
            }
            for s in self.segs.iter().filter(|s| !s.glyph) {
                let (a, b) = (r.start.max(s.buf), r.end.min(s.buf + s.len));
                if a < b {
                    let d = s.disp + (a - s.buf)..s.disp + (b - s.buf);
                    if self.display.is_char_boundary(d.start)
                        && self.display.is_char_boundary(d.end)
                    {
                        disp.push((d, *role));
                    }
                }
            }
        }
        if disp.is_empty() {
            return;
        }
        disp.sort_by_key(|d| d.0.start);
        let mut runs: Vec<(usize, RunStyle)> = Vec::with_capacity(self.runs.len() + 2 * disp.len());
        let mut push = |len: usize, st: RunStyle| match runs.last_mut() {
            Some((l, last)) if *last == st => *l += len,
            _ if len > 0 => runs.push((len, st)),
            _ => {}
        };
        let mut at = 0;
        let mut h = disp.iter().peekable();
        for &(len, st) in &self.runs {
            let end = at + len;
            let mut pos = at;
            while pos < end {
                // Highlights that end before here are done.
                while h.peek().is_some_and(|(r, _)| r.end <= pos) {
                    h.next();
                }
                match h.peek() {
                    Some((r, role)) if r.start <= pos => {
                        let to = r.end.min(end);
                        push(
                            to - pos,
                            RunStyle {
                                syntax: Some(*role),
                                ..st
                            },
                        );
                        pos = to;
                    }
                    Some((r, _)) if r.start < end => {
                        push(r.start - pos, st);
                        pos = r.start;
                    }
                    _ => {
                        push(end - pos, st);
                        pos = end;
                    }
                }
            }
            at = end;
        }
        self.runs = runs;
    }

    /// Draw line bytes `a..b` as `shown`, a glyph or the bytes themselves.
    fn push(&mut self, a: usize, b: usize, shown: &str, st: RunStyle, glyph: bool) {
        self.segs.push(Seg {
            buf: a,
            disp: self.display.len(),
            len: b - a,
            disp_len: shown.len(),
            glyph,
        });
        self.display.push_str(shown);
        match self.runs.last_mut() {
            Some((len, last)) if *last == st => *len += shown.len(),
            _ => self.runs.push((shown.len(), st)),
        }
    }

    /// The style runs covering display range `disp` (a table cell's text),
    /// cut to it.
    pub(crate) fn runs_in(&self, disp: Range<usize>) -> Vec<(usize, RunStyle)> {
        let mut out = vec![];
        let mut at = 0;
        for &(len, st) in &self.runs {
            let (a, b) = (at.max(disp.start), (at + len).min(disp.end));
            if a < b {
                out.push((b - a, st));
            }
            at += len;
        }
        out
    }

    /// The line bytes drawn in line range `buf`, as line ranges in order.
    fn shown(&self, buf: &Range<usize>) -> Vec<Range<usize>> {
        self.segs
            .iter()
            .map(|s| s.buf.max(buf.start)..(s.buf + s.len).min(buf.end))
            .filter(|r| r.start < r.end)
            .collect()
    }

    /// The line bytes that deleting display range `disp` (as the user sees
    /// the line) takes, as sorted, disjoint line ranges (Live Preview,
    /// PRD 4.3). They are the bytes drawn in `disp`, and:
    /// - a token whose drawn text all goes goes whole, its hidden
    ///   delimiters and a link's destination included;
    /// - a token only partly deleted keeps its hidden delimiters;
    /// - a token one of whose shown (revealed) delimiters goes loses the
    ///   others too, so none is left orphaned: on other lines too, for a
    ///   token reaching past this one (`Deletion::partners`).
    ///
    /// Source Mode shows every byte, so there the bytes are `disp` itself.
    pub(crate) fn deletion(&self, disp: Range<usize>) -> Deletion {
        let mut del: Vec<Range<usize>> = vec![];
        for s in &self.segs {
            let (a, b) = (disp.start.max(s.disp), disp.end.min(s.disp + s.disp_len));
            if a >= b {
                continue;
            }
            del.push(if s.glyph {
                s.buf..s.buf + s.len
            } else {
                s.buf + (a - s.disp)..s.buf + (b - s.disp)
            });
        }
        merge(&mut del);
        if del.is_empty() {
            return Deletion {
                bytes: del,
                partners: vec![],
                whole: vec![],
            };
        }
        // Each token with its marks, in line order.
        let mut tokens: Vec<(Range<usize>, Vec<Range<usize>>)> = vec![];
        for (m, t) in &self.syntax {
            let Some(t) = t else { continue };
            match tokens.iter_mut().find(|(o, _)| o == t) {
                Some((_, marks)) => marks.push(m.clone()),
                None => tokens.push((t.clone(), vec![m.clone()])),
            }
        }
        let covered = |del: &[Range<usize>], r: &Range<usize>| {
            del.iter().any(|d| d.start <= r.start && r.end <= d.end)
        };
        let touched = |del: &[Range<usize>], r: &Range<usize>| {
            del.iter().any(|d| d.start < r.end && r.start < d.end)
        };
        // Taking a token whole can cover another's text (nesting): repeat
        // until nothing more goes.
        let mut done = vec![false; tokens.len()];
        loop {
            let mut more = false;
            for (i, (t, marks)) in tokens.iter().enumerate() {
                if done[i] {
                    continue;
                }
                let shown = self.shown(t);
                let whole = if shown.is_empty() {
                    let (first, last) = (del[0].start, del[del.len() - 1].end);
                    first <= t.start && t.end <= last
                } else {
                    shown.iter().all(|r| covered(&del, r))
                };
                let add: Vec<Range<usize>> = if whole {
                    vec![t.clone()]
                } else if marks
                    .iter()
                    .any(|m| self.shown(m).iter().any(|r| touched(&del, r)))
                {
                    marks.clone()
                } else {
                    continue;
                };
                del.extend(add);
                merge(&mut del);
                done[i] = true;
                more = true;
            }
            if !more {
                break;
            }
        }
        // A token reaching past the line is never whole here; but when one
        // of its shown delimiters goes, so do all of them.
        let mut partners: Vec<Range<usize>> = vec![];
        for (m, t) in &self.crossing {
            if self.shown(m).iter().any(|r| touched(&del, r)) && !partners.contains(t) {
                partners.push(t.clone());
            }
        }
        for (m, t) in &self.crossing {
            if partners.contains(t) {
                del.push(m.clone());
            }
        }
        merge(&mut del);
        let whole = self.math_reach.iter();
        let whole = whole.filter(|(here, _)| touched(&del, here));
        let whole = whole.map(|(_, all)| all.clone()).collect();
        Deletion {
            bytes: del,
            partners,
            whole,
        }
    }

    /// Line offset of the character drawn at display offset `disp` (a
    /// glyph: the start of its text). None past the end.
    pub(crate) fn buf_at(&self, disp: usize) -> Option<usize> {
        let s = self
            .segs
            .iter()
            .find(|s| s.disp <= disp && disp < s.disp + s.disp_len)?;
        Some(if s.glyph {
            s.buf
        } else {
            s.buf + (disp - s.disp)
        })
    }

    /// Display offset of line offset `buf`. Hidden text collapses to the
    /// point where it was.
    pub(crate) fn disp_of(&self, buf: usize) -> usize {
        for s in &self.segs {
            if buf <= s.buf + s.len {
                if s.glyph() {
                    // Inside a glyph's text: before the glyph.
                    return if buf == s.buf + s.len {
                        s.disp + s.disp_len
                    } else {
                        s.disp
                    };
                }
                return s.disp + buf.saturating_sub(s.buf);
            }
        }
        self.display.len()
    }

    /// The display offset a range that ends at line offset `buf` ends at: as
    /// [`Self::disp_of`], but past a picture of math it ends inside, so the
    /// whole of it is marked.
    pub(crate) fn disp_end(&self, buf: usize) -> usize {
        let d = self.disp_of(buf);
        let within = |m: &&MathAt| {
            let mut segs = self.segs.iter();
            m.disp == d && segs.any(|s| s.disp == d && s.glyph && s.buf < buf)
        };
        match self.maths.iter().find(within) {
            Some(_) => d + MATH_TEXT.len(),
            None => d,
        }
    }

    /// The pictures of math in display range `disp`.
    pub(crate) fn maths_in(&self, disp: &Range<usize>) -> &[MathAt] {
        let from = self.maths.partition_point(|m| m.disp < disp.start);
        let to = self.maths.partition_point(|m| m.disp < disp.end);
        self.maths.get(from..to).unwrap_or_default()
    }

    /// Line offset of display offset `disp`. At a boundary with hidden text
    /// it is the earlier side; past the end it is the end of the line.
    pub(crate) fn buf_of(&self, disp: usize) -> usize {
        if disp >= self.display.len() {
            return self.buf_len;
        }
        for s in &self.segs {
            if disp <= s.disp + s.disp_len {
                if s.glyph() {
                    return if disp == s.disp + s.disp_len {
                        s.buf + s.len
                    } else {
                        s.buf
                    };
                }
                return s.buf + disp.saturating_sub(s.disp);
            }
        }
        self.buf_len
    }
}

/// Sort `v` and join ranges that overlap or touch.
pub(crate) fn merge(v: &mut Vec<Range<usize>>) {
    v.retain(|r| r.start < r.end);
    v.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = Vec::with_capacity(v.len());
    for r in v.drain(..) {
        match out.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    *v = out;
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
        assert_eq!(q.display, "quoted");
        assert_eq!(q.quotes, [None]);
        let q = view("> quoted", 3);
        assert_eq!(q.display, "> quoted");
        assert!(q.runs[0].1.dim);
        assert_eq!(q.quotes, [None], "the bar stays on the caret's line");
    }

    /// Line `n` (0-based) of `doc`, with the caret at `caret`.
    fn line_of(doc: &str, n: usize, caret: usize) -> LineView {
        let d = decorate(doc, 0);
        let start: usize = doc.split_inclusive('\n').take(n).map(str::len).sum();
        let line = doc
            .get(start..)
            .and_then(|r| r.lines().next())
            .unwrap_or("");
        LineView::live(
            line,
            start,
            &[&d],
            &Cursor {
                caret,
                sel: caret..caret,
            },
        )
    }

    #[test]
    fn bullets_render_as_glyphs_away_from_the_caret() {
        let doc = "- one\n  * two\n\nend\n";
        let end = doc.len();
        assert_eq!(line_of(doc, 0, end).display, "\u{2022} one");
        assert_eq!(line_of(doc, 1, end).display, "  \u{2022} two");
        assert!(line_of(doc, 0, end).runs[0].1.bullet);
        // On the caret's line the marker is raw (dimmed).
        let v = line_of(doc, 0, 2);
        assert_eq!(v.display, "- one");
        assert!(v.runs[0].1.dim);
        // Numbers are kept.
        assert_eq!(line_of("1. one\n\nx\n", 0, 9).display, "1. one");
    }

    #[test]
    fn glyphs_map_as_one_unit() {
        let doc = "- one\n\nend\n";
        let v = line_of(doc, 0, doc.len());
        let b = BULLET_TEXT.len();
        assert_eq!(v.disp_of(0), 0);
        assert_eq!(v.disp_of(1), b);
        assert_eq!(v.disp_of(2), b + 1);
        assert_eq!(v.buf_of(0), 0);
        assert_eq!(v.buf_of(b), 1);
        assert_eq!(v.buf_of(b + 1), 2);
    }

    #[test]
    fn task_checkboxes_replace_the_marker() {
        let doc = "- [ ] todo\n- [x] done\n\nend\n";
        let end = doc.len();
        let v = line_of(doc, 0, end);
        assert_eq!(v.display, format!("{CHECKBOX_TEXT} todo"));
        assert_eq!(
            v.tasks,
            [Task {
                disp: 0..CHECKBOX_TEXT.len(),
                buf: 2..5,
                checked: false
            }]
        );
        let v = line_of(doc, 1, end);
        assert!(v.tasks[0].checked);
        // The caret's line shows the raw syntax and no checkbox.
        let v = line_of(doc, 0, 7);
        assert_eq!(v.display, "- [ ] todo");
        assert!(v.tasks.is_empty());
        // Text after the checkbox maps across it.
        let v = line_of(doc, 0, end);
        assert_eq!(v.disp_of(6), CHECKBOX_TEXT.len() + 1);
        assert_eq!(v.buf_of(CHECKBOX_TEXT.len() + 1), 6);
        // The placeholder is as long as `[ ]` but still maps as one unit:
        // no offset inside the box is reachable.
        assert_eq!(v.disp_of(3), 0);
        assert_eq!(v.disp_of(5), CHECKBOX_TEXT.len());
        assert_eq!(v.buf_of(1), 2);
    }

    #[test]
    fn nested_quotes_and_alerts_draw_bars() {
        let doc = "> a\n> > b\n\n> [!CAUTION]\n> c\n\nend\n";
        let end = doc.len();
        let v = line_of(doc, 1, end);
        assert_eq!(v.display, "b");
        assert_eq!(v.quotes, [None, None]);
        let v = line_of(doc, 3, end);
        assert_eq!(v.display, "CAUTION");
        assert_eq!(v.quotes, [Some(Alert::Caution)]);
        assert!(v
            .runs
            .iter()
            .all(|(_, s)| s.bold && s.alert == Some(Alert::Caution)));
        assert_eq!(line_of(doc, 4, end).quotes, [Some(Alert::Caution)]);
        // The line after a quote has no bar.
        assert!(line_of(doc, 2, end).quotes.is_empty());
    }

    #[test]
    fn buf_at_finds_the_character_not_the_gap() {
        // Neon: adjacent links meet at hidden syntax; each visible char
        // maps into its own link.
        let doc = "[a](u)[b](v)\n\nx\n";
        let v = line_of(doc, 0, doc.len());
        assert_eq!(v.display, "ab");
        assert_eq!(v.buf_at(0), Some(1));
        assert_eq!(v.buf_at(1), Some(7));
        assert_eq!(v.buf_at(2), None, "past the end is no character");
        // A glyph maps to the start of its text.
        let doc = "- [ ] t\n\nx\n";
        let v = line_of(doc, 0, doc.len());
        assert_eq!(v.buf_at(1), Some(2));
    }

    #[test]
    fn a_selected_rule_shows_its_text_not_the_rule() {
        let doc = "a\n\n---\n\nb\n";
        let d = decorate(doc, 0);
        let v = LineView::live(
            "---",
            3,
            &[&d],
            &Cursor {
                caret: doc.len(),
                sel: 0..doc.len(),
            },
        );
        assert!(!v.rule);
        assert_eq!(v.display, "---");
    }

    #[test]
    fn rules_hide_their_text_away_from_the_caret() {
        let doc = "a\n\n---\n\nb\n";
        let v = line_of(doc, 2, 0);
        assert!(v.rule);
        assert_eq!(v.display, "");
        let v = line_of(doc, 2, 3);
        assert!(!v.rule);
        assert_eq!(v.display, "---");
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
    fn fences_become_a_header_row_away_from_the_caret() {
        let doc = "a\n\n```rust\nlet x;\n```\n\nb\n";
        // The caret on `a`, then on the `b` after the block: hidden.
        for caret in [0, doc.len() - 2] {
            let head = line_of(doc, 2, caret);
            assert_eq!(head.display, "", "{caret}");
            assert!(head.code_block);
            let f = head.fence.clone().unwrap();
            assert!(f.header);
            assert_eq!(f.badge.as_deref(), Some("rust"));
            assert_eq!(doc.get(f.block), Some("```rust\nlet x;\n```"));
            let code = line_of(doc, 3, caret);
            assert_eq!(code.display, "let x;");
            assert!(!code.fence.unwrap().header);
            let close = line_of(doc, 4, caret);
            assert_eq!(close.display, "");
            assert!(close.code_block);
            assert!(close.fence.unwrap().badge.is_none());
        }
        // The caret on either fence or in the code: both fences show
        // dimmed, with no badge.
        for caret in [3, 10, 14, 18, 21] {
            let head = line_of(doc, 2, caret);
            assert_eq!(head.display, "```rust", "{caret}");
            assert!(head.runs.iter().all(|(_, s)| s.dim));
            assert!(head.fence.unwrap().badge.is_none());
            assert_eq!(line_of(doc, 4, caret).display, "```", "{caret}");
        }
        // A selection reaching into the block reveals it too.
        let d = decorate(doc, 0);
        let v = LineView::live(
            "```rust",
            3,
            &[&d],
            &Cursor {
                caret: 0,
                sel: 0..15,
            },
        );
        assert_eq!(v.display, "```rust");
    }

    #[test]
    fn an_unclosed_fence_shows_with_the_caret_on_the_last_empty_line() {
        // Neon: after Enter at the end of an unclosed block, the caret is
        // on the Document's empty last line: still in the block.
        let doc = "```py\nx\n";
        assert_eq!(line_of(doc, 0, doc.len()).display, "```py");
        assert_eq!(line_of("```py\n", 0, 6).display, "```py");
    }

    #[test]
    fn a_fence_with_no_info_string_has_no_badge() {
        let doc = "```\nx\n```\n\nb\n";
        let head = line_of(doc, 0, doc.len());
        assert_eq!(head.display, "");
        let f = head.fence.unwrap();
        assert!(f.header && f.badge.is_none());
    }

    #[test]
    fn front_matter_shows_its_fences_dimmed_and_its_badge() {
        let doc = "---\ntitle: x\n---\n\nbody\n";
        // Wherever the caret is, in the block or not: nothing hides.
        for caret in [0, 6, 15, doc.len()] {
            let head = line_of(doc, 0, caret);
            assert_eq!(head.display, "---", "{caret}");
            assert!(head.code_block && head.heading.is_none() && !head.rule);
            assert!(head.runs.iter().all(|(_, s)| s.dim && s.mono));
            let f = head.fence.unwrap();
            assert!(f.header);
            assert_eq!(f.badge.as_deref(), Some("YAML"));
            let code = line_of(doc, 1, caret);
            assert_eq!(code.display, "title: x");
            assert!(code.code_block && code.heading.is_none());
            assert!(code.runs.iter().all(|(_, s)| !s.dim && s.mono));
            let close = line_of(doc, 2, caret);
            assert_eq!(close.display, "---");
            assert!(close.code_block && !close.rule);
            assert!(close.fence.unwrap().badge.is_none());
        }
    }

    #[test]
    fn indented_code_has_no_header_row() {
        let doc = "    x\n\nb\n";
        let v = line_of(doc, 0, doc.len());
        assert_eq!(v.display, "    x");
        assert!(v.code_block && v.fence.is_none());
    }

    #[test]
    fn a_revealed_link_shows_the_escapes_in_its_url() {
        let doc = "| [a](x\\|y) |\n|---|\n";
        let line = doc.lines().next().unwrap();
        let d = decorate(doc, 0);
        let at = |caret: usize| {
            LineView::live(
                line,
                0,
                &[&d],
                &Cursor {
                    caret,
                    sel: caret..caret,
                },
            )
            .display
        };
        // Away from the link, its URL is hidden.
        assert_eq!(at(doc.len()), "| a |");
        // In it, the whole link shows as written, the `\` too.
        assert_eq!(at(3), line);
    }

    #[test]
    fn runs_in_cuts_runs_to_a_cell() {
        let v = view("| a **b** c |", 0);
        assert_eq!(v.display, "| a b c |");
        let runs = v.runs_in(2..7);
        assert_eq!(runs.iter().map(|r| r.0).sum::<usize>(), 5);
        let bold: Vec<_> = runs.iter().map(|(l, s)| (*l, s.bold)).collect();
        assert_eq!(bold, [(2, false), (1, true), (2, false)]);
        assert!(v.runs_in(3..3).is_empty());
        assert!(v.runs_in(50..60).is_empty());
    }

    /// Where `sub` starts in `text`.
    fn at(text: &str, sub: &str) -> usize {
        text.find(sub).unwrap()
    }

    /// `text` with `ranges` deleted.
    fn without(text: &str, ranges: &[Range<usize>]) -> String {
        let mut out = text.to_string();
        for r in ranges.iter().rev() {
            out.replace_range(r.clone(), "");
        }
        out
    }

    /// Deleting what is drawn takes hidden syntax whose token's drawn text
    /// all goes, and keeps the hidden syntax of a token only partly
    /// deleted.
    #[test]
    fn a_deletion_takes_whole_tokens_and_keeps_partial_ones() {
        let cases: &[(&str, &str, &str, &str)] = &[
            // (line, caret after, drawn text deleted, line after)
            (
                "[click](https://example.com) here",
                "here",
                "click ",
                "here",
            ),
            ("**bold** text", "text", "bold ", "text"),
            ("see **bold**", "see", " bold", "see"),
            ("**ab cd** x", " x", "cd ", "**ab **x"),
            ("a `code` b", " b", "code", "a  b"),
            ("a `code` b", " b", "a code", " b"),
            ("*em* b", " b", "em", " b"),
            ("[**x**](u) y", " y", "x ", "y"),
            ("[a **x**](u) y", " y", "x", "[a ](u) y"),
        ];
        for &(line, caret, gone, want) in cases {
            let v = view(line, at(line, caret) + caret.len());
            let d = at(&v.display, gone);
            let del = v.deletion(d..d + gone.len()).bytes;
            assert_eq!(without(line, &del), want, "{line:?} less {gone:?}");
        }
    }

    /// Revealed syntax (the caret's token) is drawn, so it is deleted as
    /// text; but when one of a token's delimiters goes, the others go too.
    #[test]
    fn a_deletion_leaves_no_revealed_delimiter_orphaned() {
        let cases: &[(&str, usize, &str, &str)] = &[
            // (line, caret, drawn text deleted, line after)
            ("**bold**", 8, "**", "bold"),
            ("**bold text**", 11, "text", "**bold **"),
            ("[label](url) x", 3, "[la", "bel x"),
            ("[label](url) x", 3, "bel](url)", "la x"),
            ("**bold**", 8, "**bold**", ""),
        ];
        for &(line, caret, gone, want) in cases {
            let v = view(line, caret);
            assert_eq!(v.display, line, "revealed");
            let d = line.find(gone).unwrap();
            let del = v.deletion(d..d + gone.len()).bytes;
            assert_eq!(without(line, &del), want, "{line:?} less {gone:?}");
        }
    }

    proptest::proptest! {
        /// For any line of inline syntax, caret and drawn range, a
        /// deletion is sorted, disjoint ranges on char boundaries within
        /// the line, takes every byte drawn in the range, and leaves each
        /// token whole, gone, or with none of its delimiters cut: a token
        /// either keeps all its marks or loses them all.
        #[test]
        fn a_deletion_never_orphans_a_delimiter(
            parts in proptest::collection::vec(
                proptest::sample::select(vec![
                    "**b**", "*i*", "`c`", "[l](u)", "[**x** y](z)", "~~s~~",
                    "![a](p)", "word", " ", "é", "x",
                ]),
                1..8,
            ),
            caret in 0usize..64,
            a in 0usize..64,
            b in 0usize..64,
        ) {
            let line: String = parts.concat();
            let mut caret = caret.min(line.len());
            while !line.is_char_boundary(caret) {
                caret -= 1;
            }
            let v = view(&line, caret);
            let n = v.display.len();
            let (mut a, mut b) = (a.min(b).min(n), a.max(b).min(n));
            while !v.display.is_char_boundary(a) {
                a -= 1;
            }
            while !v.display.is_char_boundary(b) {
                b += 1;
            }
            let del = v.deletion(a..b).bytes;
            let mut last = 0;
            for r in &del {
                proptest::prop_assert!(last <= r.start && r.start < r.end && r.end <= line.len());
                proptest::prop_assert!(line.is_char_boundary(r.start) && line.is_char_boundary(r.end));
                last = r.end + 1;
            }
            let gone = |r: &Range<usize>| del.iter().any(|d| d.start <= r.start && r.end <= d.end);
            for r in v.shown(&(0..line.len())) {
                let (da, db) = (v.disp_of(r.start), v.disp_of(r.end));
                if a <= da && db <= b && da < db {
                    proptest::prop_assert!(gone(&r), "drawn {r:?} in {a}..{b} kept: {del:?}");
                }
            }
            for (m, t) in &v.syntax {
                let Some(t) = t else { continue };
                if gone(t) {
                    continue;
                }
                let marks: Vec<_> = v.syntax.iter().filter(|(_, o)| o.as_ref() == Some(t)).collect();
                let cut = marks.iter().filter(|(m, _)| del.iter().any(|d| d.start < m.end && m.start < d.end)).count();
                proptest::prop_assert!(
                    cut == 0 || marks.iter().all(|(m, _)| gone(m)),
                    "{line:?} caret {caret} less {a}..{b}: {del:?} cuts {m:?} of {t:?}"
                );
            }
        }
    }

    /// What Source Mode draws of `text`'s only line, as (text, style).
    fn source_runs(text: &str) -> Vec<(String, RunStyle)> {
        let d = markaround_syntax::decorate::decorate(text, 0);
        let v = LineView::source_styled(text, 0, &[&d]);
        assert_eq!(v.display, text, "every byte shows as itself");
        let mut at = 0;
        v.runs
            .iter()
            .map(|&(len, st)| {
                at += len;
                (text.get(at - len..at).unwrap().to_string(), st)
            })
            .collect()
    }

    #[test]
    fn source_mode_tells_the_markdown_apart() {
        let style = |text: &str, part: &str| {
            let runs = source_runs(text);
            let run = runs.iter().find(|r| r.0 == part);
            run.unwrap_or_else(|| panic!("{part:?} in {runs:?}")).1
        };
        assert!(style("a **b** c", "b").bold && style("a **b** c", "**").dim);
        assert!(style("a *b* c", "b").italic);
        assert!(style("a ~~b~~ c", "b").strike);
        assert!(style("a `b` c", "b").code);
        assert!(style("[to](http://x.y) c", "to").link);
        assert!(style("[to](http://x.y) c", "](http://x.y)").dim);
        assert!(style("# Title", "# ").dim);
        let title = style("# Title", "Title");
        assert!(title.bold && title.syntax == Some(Role::Constant));
        assert!(style("> said", "> ").dim && style("> said", "said").quote);
        assert!(style("> [!TIP]", "TIP").alert.is_some());
        assert!(style("- item", "-").dim);
        assert_eq!(style("12. item", "12.").syntax, Some(Role::Punctuation));
        assert!(style("- [x] done", "- [x]").dim);
        assert!(style("---", "---").dim);
        let math = |text: &str| {
            let runs = source_runs(text);
            runs.iter().find(|r| r.0.contains('x')).unwrap().1.syntax
        };
        assert_eq!(math("$x$ y"), Some(Role::String));
        // Neon: in a heading too, whose colour goes around it.
        assert_eq!(math("# T $x$ y"), Some(Role::String));
        assert_eq!(style("# T $x$ y", " y").syntax, Some(Role::Constant));
        // An image's text is not drawn as Live Preview's chip.
        assert!(!style("a ![alt](p.png)", "alt").image);
        // Plain text is.
        assert_eq!(style("a *b* c", " c"), RunStyle::default());
    }

    #[test]
    fn source_mode_dims_a_tables_lines_and_bolds_its_header() {
        let text = r"| a \| b | c |";
        let row = |kind| {
            let mut v = LineView::source(text);
            v.style_table_source(kind);
            assert_eq!(v.runs.iter().map(|r| r.0).sum::<usize>(), text.len());
            v.runs
        };
        let dim = |runs: &[(usize, RunStyle)]| -> usize {
            runs.iter().filter(|r| r.1.dim).map(|r| r.0).sum()
        };
        assert_eq!(dim(&row(RowKind::Body(0))), 3, "not the escaped pipe");
        assert!(row(RowKind::Header).iter().all(|r| r.1.bold));
        assert_eq!(dim(&row(RowKind::Delimiter)), text.len());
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
            "# ",
            "text",
            " ",
            "é",
            "😀",
            "\n",
            "\r\n",
            "\n\n",
            "- ",
            "> ",
            "**",
            "*",
            "_",
            "~~",
            "`",
            "```\n",
            "~~~rust\n",
            "[",
            "](u)",
            "<",
            ">",
            "$",
            "===\n",
            "    ",
            "[ ] ",
            "[x] ",
            "* ",
            "1. ",
            "> [!NOTE]\n",
            "---\n",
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
                // Visible text is the line's text with whole pieces removed
                // or replaced by a one-char glyph.
                prop_assert!(v.display.len() <= text.len() + 2 * v.display.matches(BULLET_TEXT).count());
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
