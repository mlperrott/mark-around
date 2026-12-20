//! The Ribbon's Home commands as minimal text edits (ADR-0002): each
//! command touches only the delimiters and line prefixes it adds or
//! removes, never re-serializes, and never adds or removes a line break, so
//! CRLF files stay CRLF.
//!
//! Every command works on `region`: the whole lines (without the last
//! line's terminator) that the selection touches, starting at Document
//! offset `base`. It returns the edits in Document offsets, and where the
//! selection goes afterwards.

use crate::dialect_options;
use pulldown_cmark::{Event, Parser, Tag};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Bold,
    Italic,
    Strikethrough,
    InlineCode,
    ClearFormatting,
    /// Set the heading level of the selected lines; 0 makes them paragraphs.
    Heading(u8),
    Blockquote,
    BulletedList,
    NumberedList,
    TaskList,
    Indent,
    Outdent,
}

impl Command {
    /// Inline commands do nothing inside a code block, where markup is text.
    pub fn is_inline(self) -> bool {
        matches!(
            self,
            Command::Bold
                | Command::Italic
                | Command::Strikethrough
                | Command::InlineCode
                | Command::ClearFormatting
        )
    }
}

/// Replace `range` (Document offsets) with `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub range: Range<usize>,
    pub text: String,
}

/// What a command does: edits sorted by position and not overlapping, and
/// the selection afterwards (offsets in the edited text). With no edits,
/// only the caret moves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub edits: Vec<TextEdit>,
    pub anchor: usize,
    pub caret: usize,
}

impl Outcome {
    /// The smallest range of the old text covering every edit, and what
    /// replaces it, so a caller can apply the command as one replacement.
    /// Bytes between the edits are copied from `region` unchanged.
    pub fn splice(&self, region: &str, base: usize) -> Option<(Range<usize>, String)> {
        let first = self.edits.first()?;
        let last = self.edits.last()?;
        let (start, end) = (first.range.start, last.range.end);
        // Edits must be in order, not inverted, and inside the region.
        if end.checked_sub(base)? > region.len() {
            return None;
        }
        let mut out = String::new();
        let mut at = start;
        for e in &self.edits {
            if e.range.start < at || e.range.end < e.range.start {
                return None;
            }
            out.push_str(region.get(at.checked_sub(base)?..e.range.start - base)?);
            out.push_str(&e.text);
            at = e.range.end;
        }
        Some((start..end, out))
    }
}

/// Run `cmd` on the selection `anchor`/`caret`. `None` when the command
/// changes nothing, or the offsets do not fit `region` (out of bounds or
/// not on a char boundary).
pub fn apply(
    cmd: Command,
    region: &str,
    base: usize,
    anchor: usize,
    caret: usize,
) -> Option<Outcome> {
    let sel = anchor.min(caret)..anchor.max(caret);
    let ok = |o: usize| o >= base && region.is_char_boundary(o - base);
    // Offsets past `region` must not overflow (`lines` steps one past it).
    if base.checked_add(region.len() + 1).is_none() || !ok(sel.start) || !ok(sel.end) {
        return None;
    }
    let lines = lines(region, base, &sel);
    let edits = match cmd {
        Command::Bold => return toggle_inline(Inline::Bold, region, base, &lines, &sel, caret),
        Command::Italic => return toggle_inline(Inline::Italic, region, base, &lines, &sel, caret),
        Command::Strikethrough => {
            return toggle_inline(Inline::Strike, region, base, &lines, &sel, caret)
        }
        Command::InlineCode => {
            return toggle_inline(Inline::Code, region, base, &lines, &sel, caret)
        }
        Command::ClearFormatting => clear_formatting(region, base, &sel),
        Command::Heading(level) => set_heading(&lines, level.min(6)),
        Command::Blockquote => toggle_quote(&lines),
        Command::BulletedList => toggle_list(&lines, ListKind::Bullet),
        Command::NumberedList => toggle_list(&lines, ListKind::Numbered),
        Command::TaskList => toggle_list(&lines, ListKind::Task),
        Command::Indent => indent(&lines, true),
        Command::Outdent => indent(&lines, false),
    };
    if edits.is_empty() {
        return None;
    }
    // A caret at an insertion point moves past what was inserted there.
    let (anchor, caret) = if anchor == caret {
        let c = map(&edits, caret, true);
        (c, c)
    } else {
        // A selection keeps what was inserted at its start inside it.
        let at = |p: usize| map(&edits, p, p != sel.start);
        (at(anchor), at(caret))
    };
    Some(Outcome {
        edits,
        anchor,
        caret,
    })
}

/// Where `pos` lands after `edits`. A position inside a replaced range
/// moves into the replacement; one at a pure insertion moves past it if
/// `after`.
pub fn map(edits: &[TextEdit], pos: usize, after: bool) -> usize {
    let mut delta: isize = 0;
    for ed in edits {
        let (s, e, n) = (ed.range.start, ed.range.end, ed.text.len());
        if e < pos || (e == pos && (s < e || after)) {
            delta += n as isize - (e - s) as isize;
        } else if s < pos {
            return (s as isize + delta) as usize + (pos - s).min(n);
        } else {
            break;
        }
    }
    (pos as isize + delta) as usize
}

/// One line of the region: its Document offset and text without the
/// terminator.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Line<'a> {
    pub(crate) start: usize,
    pub(crate) text: &'a str,
}

impl Line<'_> {
    pub(crate) fn end(&self) -> usize {
        self.start + self.text.len()
    }

    pub(crate) fn is_blank(&self) -> bool {
        self.text.bytes().all(|b| b == b' ' || b == b'\t')
    }
}

/// The region's lines that the selection touches. A non-empty selection
/// ending at the very start of a line (a triple-click) leaves that line out.
pub(crate) fn lines<'a>(region: &'a str, base: usize, sel: &Range<usize>) -> Vec<Line<'a>> {
    let mut out = vec![];
    let mut start = base;
    for raw in region.split('\n') {
        let text = raw.strip_suffix('\r').unwrap_or(raw);
        let line = Line { start, text };
        let touches = line.start <= sel.end
            && sel.start <= line.end()
            && !(sel.start < sel.end && sel.end == line.start);
        if touches {
            out.push(line);
        }
        start += raw.len() + 1;
    }
    out
}

/// A line's Markdown prefixes, as byte offsets within the line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Anatomy {
    /// After the block quote markers (and the one space each may take).
    pub(crate) quote_end: usize,
    /// After the indentation that follows the quote markers.
    pub(crate) indent_end: usize,
    /// A list marker: its range, and whether it is ordered.
    pub(crate) marker: Option<(Range<usize>, bool)>,
    /// After the marker and the spaces following it.
    pub(crate) marker_end: usize,
    /// A task box `[ ]` plus the space after it.
    pub(crate) task: Option<Range<usize>>,
    /// An ATX heading's `#`s plus the spaces after them.
    pub(crate) heading: Option<Range<usize>>,
    /// Where the line's inline content starts.
    pub(crate) content: usize,
}

fn spaces(b: &[u8], from: usize) -> usize {
    b.get(from..).map_or(0, |t| {
        t.iter().take_while(|&&c| c == b' ' || c == b'\t').count()
    })
}

/// A thematic break such as `---` or `* * *`, which is not a list item.
fn is_rule(rest: &[u8]) -> bool {
    let mut kind = None;
    let mut n = 0;
    for &c in rest {
        match c {
            b' ' | b'\t' => {}
            b'-' | b'*' | b'_' if kind.is_none_or(|k| k == c) => {
                kind = Some(c);
                n += 1;
            }
            _ => return false,
        }
    }
    n >= 3
}

pub(crate) fn anatomy(line: &str) -> Anatomy {
    let b = line.as_bytes();
    let mut a = Anatomy::default();
    // Quote markers: up to three spaces, `>`, and one optional space.
    loop {
        let lead = b
            .get(a.quote_end..)
            .map_or(0, |t| t.iter().take(3).take_while(|&&c| c == b' ').count());
        if b.get(a.quote_end + lead) != Some(&b'>') {
            break;
        }
        a.quote_end += lead + 1;
        if matches!(b.get(a.quote_end), Some(b' ' | b'\t')) {
            a.quote_end += 1;
        }
    }
    a.indent_end = a.quote_end + spaces(b, a.quote_end);
    let mut at = a.indent_end;
    let rest = b.get(at..).unwrap_or_default();
    let ends_marker = |i: usize| matches!(b.get(i), None | Some(b' ' | b'\t'));
    if !is_rule(rest) {
        let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
        if matches!(rest.first(), Some(b'-' | b'*' | b'+')) && ends_marker(at + 1) {
            a.marker = Some((at..at + 1, false));
        } else if (1..=9).contains(&digits)
            && matches!(rest.get(digits), Some(b'.' | b')'))
            && ends_marker(at + digits + 1)
        {
            a.marker = Some((at..at + digits + 1, true));
        }
    }
    if let Some((m, _)) = &a.marker {
        at = m.end + spaces(b, m.end).min(4);
        let task = b.get(at..at + 3);
        if matches!(task, Some(b"[ ]" | b"[x]" | b"[X]")) && ends_marker(at + 3) {
            let end = at + 3 + usize::from(b.get(at + 3).is_some());
            a.task = Some(at..end);
            at = end;
        }
    }
    a.marker_end = at;
    let hashes = b
        .get(at..)
        .map_or(0, |t| t.iter().take_while(|&&c| c == b'#').count());
    // An ATX heading may be indented by up to three spaces on its own.
    if (1..=6).contains(&hashes)
        && ends_marker(at + hashes)
        && (a.marker.is_some() || at - a.quote_end <= 3)
    {
        let end = at + hashes + spaces(b, at + hashes);
        a.heading = Some(at..end);
        at = end;
    }
    a.content = at;
    a
}

fn edit(line: &Line, range: Range<usize>, text: impl Into<String>) -> TextEdit {
    TextEdit {
        range: line.start + range.start..line.start + range.end,
        text: text.into(),
    }
}

/// The non-blank lines from the first to the last one selected, blank
/// lines between them included.
pub(crate) fn span<'a, 'b>(lines: &'b [Line<'a>]) -> &'b [Line<'a>] {
    let first = lines.iter().position(|l| !l.is_blank());
    let last = lines.iter().rposition(|l| !l.is_blank());
    match (first, last) {
        (Some(f), Some(l)) => &lines[f..=l],
        _ => &[],
    }
}

fn set_heading(lines: &[Line], level: u8) -> Vec<TextEdit> {
    let want = if level == 0 {
        String::new()
    } else {
        format!("{} ", "#".repeat(level as usize))
    };
    let mut edits = vec![];
    for l in lines.iter().filter(|l| !l.is_blank()) {
        let a = anatomy(l.text);
        match a.heading {
            Some(h) => {
                let hashes = l.text.get(h.clone()).map_or(0, |t| t.trim_end().len());
                if hashes != level as usize {
                    // Keep the user's spacing after the `#`s when the
                    // level changes; drop it with them when they go.
                    let keep = if level == 0 { h.end } else { h.start + hashes };
                    let text = if level == 0 {
                        String::new()
                    } else {
                        "#".repeat(level as usize)
                    };
                    edits.push(edit(l, h.start..keep, text));
                }
            }
            None if level > 0 => edits.push(edit(l, a.content..a.content, want.clone())),
            None => {}
        }
    }
    edits
}

fn toggle_quote(lines: &[Line]) -> Vec<TextEdit> {
    let lines = span(lines);
    let quoted = lines
        .iter()
        .filter(|l| !l.is_blank())
        .all(|l| anatomy(l.text).quote_end > 0);
    let mut edits = vec![];
    for l in lines {
        if quoted {
            // Remove the outermost `>` and the space after it.
            let b = l.text.as_bytes();
            if let Some(gt) = b.iter().take(4).position(|&c| c == b'>') {
                let sp = usize::from(matches!(b.get(gt + 1), Some(b' ' | b'\t')));
                edits.push(edit(l, gt..gt + 1 + sp, ""));
            }
        } else if l.is_blank() {
            edits.push(edit(l, 0..0, ">"));
        } else {
            edits.push(edit(l, 0..0, "> "));
        }
    }
    edits
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListKind {
    Bullet,
    Numbered,
    Task,
}

fn toggle_list(lines: &[Line], kind: ListKind) -> Vec<TextEdit> {
    let targets: Vec<(Line, Anatomy)> = lines
        .iter()
        .filter(|l| !l.is_blank())
        .map(|l| (*l, anatomy(l.text)))
        .collect();
    let is = |a: &Anatomy| match kind {
        ListKind::Bullet => matches!(a.marker, Some((_, false))) && a.task.is_none(),
        ListKind::Numbered => matches!(a.marker, Some((_, true))) && a.task.is_none(),
        ListKind::Task => a.task.is_some(),
    };
    let mut edits = vec![];
    if !targets.is_empty() && targets.iter().all(|(_, a)| is(a)) {
        // Off: back to plain paragraphs.
        for (l, a) in &targets {
            if let Some((m, _)) = &a.marker {
                edits.push(edit(l, m.start..a.marker_end, ""));
            }
        }
        return edits;
    }
    let mut n = 0usize;
    for (l, a) in &targets {
        n += 1;
        match (kind, &a.marker) {
            (ListKind::Bullet, Some((m, ordered))) => {
                if *ordered {
                    edits.push(edit(l, m.clone(), "-"));
                }
                if let Some(t) = &a.task {
                    edits.push(edit(l, t.clone(), ""));
                }
            }
            (ListKind::Numbered, Some((m, ordered))) => {
                if !*ordered {
                    edits.push(edit(l, m.clone(), format!("{n}.")));
                }
                if let Some(t) = &a.task {
                    edits.push(edit(l, t.clone(), ""));
                }
            }
            (ListKind::Task, Some((m, _))) => {
                if a.task.is_none() {
                    // A marker at the end of the line has no space after it.
                    let at = a.marker_end;
                    let text = if at == m.end { " [ ] " } else { "[ ] " };
                    edits.push(edit(l, at..at, text));
                }
            }
            (kind, None) => {
                let text = match kind {
                    ListKind::Bullet => "- ".to_string(),
                    ListKind::Numbered => format!("{n}. "),
                    ListKind::Task => "- [ ] ".to_string(),
                };
                edits.push(edit(l, a.indent_end..a.indent_end, text));
            }
        }
    }
    edits
}

/// Nest list items one level deeper, or bring them one level out. The step
/// is the width of the first selected item's marker and its spacing, which
/// is how far a child item must be indented under a sibling like it. Lines
/// with no list item among them are left alone.
pub(crate) fn indent(lines: &[Line], deeper: bool) -> Vec<TextEdit> {
    let targets: Vec<(Line, Anatomy)> = lines
        .iter()
        .filter(|l| !l.is_blank())
        .map(|l| (*l, anatomy(l.text)))
        .collect();
    let Some(step) = targets.iter().find_map(|(_, a)| {
        let (m, _) = a.marker.as_ref()?;
        let after = a.task.as_ref().map_or(a.marker_end, |t| t.start);
        // At least the marker and one space; a 3+ digit marker needs more
        // than 4 (`100. ` is 5), so no upper clamp.
        Some((after - m.start).max(m.len() + 1))
    }) else {
        return vec![];
    };
    let mut edits = vec![];
    for (l, a) in &targets {
        let at = a.quote_end;
        if deeper {
            edits.push(edit(l, at..at, " ".repeat(step)));
        } else {
            let b = l.text.as_bytes();
            let n = if b.get(at) == Some(&b'\t') {
                1
            } else {
                b.get(at..).map_or(0, |t| {
                    t.iter().take(step).take_while(|&&c| c == b' ').count()
                })
            };
            if n > 0 {
                edits.push(edit(l, at..at + n, ""));
            }
        }
    }
    edits
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Inline {
    Bold,
    Italic,
    Strike,
    Code,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// An inline styled span in the region: its whole range and its content,
/// in region offsets. The delimiters are the two ranges between them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Styled {
    style: Inline,
    outer: Range<usize>,
    inner: Range<usize>,
}

impl Styled {
    fn delimiters(&self) -> [Range<usize>; 2] {
        [
            self.outer.start..self.inner.start,
            self.inner.end..self.outer.end,
        ]
    }
}

/// An open container while walking the parse: the styled span it starts
/// (if any), and the extent of its content so far.
type Open = (Option<(Inline, Range<usize>)>, Option<Range<usize>>);

/// Every bold, italic, strikethrough and inline code span in `region`, as
/// pulldown-cmark parses it (ADR-0003), so a command and the Ribbon's
/// flags agree on what is styled.
fn styled_spans(region: &str) -> Vec<Styled> {
    // Open containers: the styled span they start (if any), and the
    // extent of their content so far.
    let mut stack: Vec<Open> = vec![];
    let mut out = vec![];
    let widen = |stack: &mut Vec<Open>, r: &Range<usize>| {
        if let Some((_, inner)) = stack.last_mut() {
            *inner = Some(match inner.take() {
                Some(i) => i.start.min(r.start)..i.end.max(r.end),
                None => r.clone(),
            });
        }
    };
    for (ev, r) in Parser::new_ext(region, dialect_options()).into_offset_iter() {
        match ev {
            Event::Start(tag) => {
                widen(&mut stack, &r);
                let style = match tag {
                    Tag::Strong => Some(Inline::Bold),
                    Tag::Emphasis => Some(Inline::Italic),
                    Tag::Strikethrough => Some(Inline::Strike),
                    _ => None,
                };
                stack.push((style.map(|s| (s, r.clone())), None));
            }
            Event::End(_) => {
                if let Some((Some((style, outer)), Some(inner))) = stack.pop() {
                    out.push(Styled {
                        style,
                        outer,
                        inner,
                    });
                }
            }
            Event::Code(_) => {
                widen(&mut stack, &r);
                let t = region.as_bytes().get(r.clone()).unwrap_or_default();
                let n = t.iter().take_while(|&&c| c == b'`').count();
                let body = t.get(n..t.len().saturating_sub(n)).unwrap_or_default();
                // One space of padding each side is part of the syntax.
                let pad = usize::from(
                    body.len() >= 2
                        && body.first() == Some(&b' ')
                        && body.last() == Some(&b' ')
                        && body.iter().any(|&c| c != b' '),
                );
                if n > 0 && t.len() >= 2 * (n + pad) {
                    out.push(Styled {
                        style: Inline::Code,
                        outer: r.clone(),
                        inner: r.start + n + pad..r.end - n - pad,
                    });
                }
            }
            _ => widen(&mut stack, &r),
        }
    }
    out
}

/// For each segment (sorted, from the selected lines in order), the
/// innermost span holding it, in one sweep: spans of one style are nested
/// or apart, never crossing, so the open spans at a point form a stack.
/// `spans` is sorted by start, outermost first on ties.
fn holders<'a>(spans: &'a [Styled], segs: &[Range<usize>]) -> Vec<Option<&'a Styled>> {
    let holds = |sp: &Styled, seg: &Range<usize>| {
        if seg.is_empty() {
            sp.outer.start < seg.start && seg.start < sp.outer.end
        } else {
            sp.outer.start <= seg.start && seg.end <= sp.outer.end
        }
    };
    let mut stack: Vec<&Styled> = vec![];
    let mut next = 0;
    let mut out = vec![];
    for seg in segs {
        while let Some(sp) = spans.get(next).filter(|sp| sp.outer.start <= seg.start) {
            // Spans that ended before this one starts can hold nothing
            // further on.
            while stack.last().is_some_and(|t| t.outer.end <= sp.outer.start) {
                stack.pop();
            }
            stack.push(sp);
            next += 1;
        }
        while stack.last().is_some_and(|t| t.outer.end < seg.start) {
            stack.pop();
        }
        out.push(stack.iter().rev().copied().find(|sp| holds(sp, seg)));
    }
    out
}

/// Deletions of `ranges` (region offsets), merged where they touch.
fn deletions(mut ranges: Vec<Range<usize>>, base: usize) -> Vec<TextEdit> {
    ranges.retain(|r| !r.is_empty());
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut edits: Vec<TextEdit> = vec![];
    for r in ranges {
        let r = r.start + base..r.end + base;
        match edits.last_mut() {
            Some(last) if r.start <= last.range.end => {
                last.range.end = last.range.end.max(r.end);
            }
            _ => edits.push(TextEdit {
                range: r,
                text: String::new(),
            }),
        }
    }
    edits
}

/// Where a caret at `c`, in the closing run of text both bold and italic
/// (`***word***`), goes to end `style`, or to go back to it once ended. In
/// one run, which delimiter closes what is settled by what is typed
/// between, whichever span the parse puts outside: with one `*` behind the
/// caret it is out of the italic, with two out of the bold, with three out
/// of both.
fn in_shared_run(style: Inline, spans: &[Styled], region: &str, c: usize) -> Option<usize> {
    let n = match style {
        Inline::Bold => 2,
        Inline::Italic => 1,
        _ => return None,
    };
    let both = |sp: &&Styled| matches!(sp.style, Inline::Bold | Inline::Italic);
    spans.iter().filter(both).find_map(|inner| {
        let closed = c.checked_sub(inner.inner.end).filter(|&k| k <= 3)?;
        spans
            .iter()
            .filter(both)
            .find(|sp| sp.style != inner.style && sp.inner == inner.outer)?;
        let on = match style {
            Inline::Bold => closed < 2,
            _ => closed % 2 == 0,
        };
        if on {
            return Some(c + n);
        }
        // After all of it, a word that follows is the one meant.
        let word = region.get(c..)?.chars().next().is_some_and(is_word);
        (closed < 3 || !word).then(|| c - n)
    })
}

/// Where a caret at `c` goes to end `style`: past the closing delimiter of
/// the span whose text it is at the end of. `None` when it is not at the
/// end of one.
fn past_end(style: Inline, spans: &[Styled], c: usize) -> Option<usize> {
    let sp = spans
        .iter()
        .filter(|sp| sp.style == style && sp.inner.start < c && c < sp.outer.end)
        .min_by_key(|sp| sp.outer.len())?;
    // Only the closing delimiters of spans inside it may be in between.
    let mut at = c;
    while at < sp.inner.end {
        at = spans
            .iter()
            .filter(|t| t.inner.end == at && t.outer.end <= sp.inner.end)
            .map(|t| t.outer.end)
            .find(|&end| end > at)?;
    }
    Some(sp.outer.end)
}

/// A caret at the end of styled text: the text stays styled, and what is
/// typed next is not. Just after the span it goes back in, to continue it.
/// `None` elsewhere, where the command wraps or unwraps a word. `spans` are
/// `region`'s.
fn step_over_end(
    style: Inline,
    spans: &[Styled],
    region: &str,
    base: usize,
    caret: usize,
) -> Option<Outcome> {
    let c = caret.checked_sub(base)?;
    let outcome = |edits, to: usize| Outcome {
        edits,
        anchor: to + base,
        caret: to + base,
    };
    let step = |spans: &[Styled], region: &str, c: usize| {
        in_shared_run(style, spans, region, c).or_else(|| past_end(style, spans, c))
    };
    if let Some(to) = step(spans, region, c) {
        return Some(outcome(vec![], to));
    }
    let (before, after) = region.split_at_checked(c)?;
    if !after.chars().next().is_some_and(is_word) {
        if let Some(sp) = spans
            .iter()
            .find(|sp| sp.style == style && sp.outer.end == c)
        {
            return Some(outcome(vec![], sp.inner.end));
        }
    }
    // `**word |**` is not bold: a closing delimiter can't follow a space.
    // The space typed goes outside. Not where the space is code, or the
    // text at the caret, or starting there, has the style as it is.
    if !after.starts_with(['*', '_', '~'])
        || spans.iter().any(|sp| {
            (sp.style == style || sp.style == Inline::Code)
                && sp.outer.start <= c
                && c < sp.outer.end
        })
    {
        return None;
    }
    let text = before.trim_end_matches([' ', '\t']);
    let space = before.get(text.len()..).filter(|s| !s.is_empty())?;
    let trimmed = format!("{text}{after}");
    let to = step(&styled_spans(&trimmed), &trimmed, text.len()).filter(|&to| to > text.len())?
        + space.len();
    let edits = vec![
        TextEdit {
            range: text.len() + base..c + base,
            text: String::new(),
        },
        TextEdit {
            range: to + base..to + base,
            text: space.to_string(),
        },
    ];
    Some(outcome(edits, to))
}

fn toggle_inline(
    style: Inline,
    region: &str,
    base: usize,
    lines: &[Line],
    sel: &Range<usize>,
    caret: usize,
) -> Option<Outcome> {
    // Segments in region offsets: the selected text of each line, without
    // the line's Markdown prefixes and surrounding whitespace. With no
    // selection, the word around the caret (possibly empty).
    let mut segs: Vec<Range<usize>> = vec![];
    let empty = sel.is_empty();
    let mut spans = styled_spans(region);
    if empty {
        if let Some(out) = step_over_end(style, &spans, region, base, caret) {
            return Some(out);
        }
    }
    for l in lines {
        let a = anatomy(l.text);
        let (ls, le) = (l.start - base, l.end() - base);
        let (s, e) = if empty {
            // A caret in the line's prefixes (`# `, `- `) works on the
            // first word of its content.
            let at = (sel.start - base)
                .max(ls + a.content)
                .min(le.max(ls + a.content));
            let left: usize = region
                .get(ls..at)
                .unwrap_or_default()
                .chars()
                .rev()
                .take_while(|&c| is_word(c))
                .map(char::len_utf8)
                .sum();
            let right: usize = region
                .get(at..le)
                .unwrap_or_default()
                .chars()
                .take_while(|&c| is_word(c))
                .map(char::len_utf8)
                .sum();
            (at - left, at + right)
        } else {
            (sel.start.max(l.start) - base, sel.end.min(l.end()) - base)
        };
        let s = s.max(ls + a.content);
        let e = e.max(s);
        let text = region.get(s..e).unwrap_or_default();
        let (s, e) = (
            s + text.len() - text.trim_start().len(),
            e - (text.len() - text.trim_end().len()),
        );
        if s < e || (empty && s == e) {
            segs.push(s..e.max(s));
        }
    }
    let seg0 = segs.first().cloned()?;
    spans.retain(|sp| sp.style == style);
    spans.sort_by_key(|sp| (sp.outer.start, std::cmp::Reverse(sp.outer.end)));
    let held = holders(&spans, &segs);
    let (open0, _) = delimiters(style, region.get(seg0.clone()).unwrap_or_default());
    let mut edits: Vec<TextEdit> = vec![];
    // A pair just inserted with nothing typed in it (`**|**`): the runs of
    // the delimiter character on each side say whether it holds the style.
    let empty_pair = seg0
        .is_empty()
        .then(|| {
            let b = region.as_bytes();
            let c = *open0.as_bytes().first()?;
            let l = b
                .get(..seg0.start)?
                .iter()
                .rev()
                .take_while(|&&x| x == c)
                .count();
            let r = b.get(seg0.start..)?.iter().take_while(|&&x| x == c).count();
            let n = match style {
                Inline::Bold | Inline::Strike => (l >= 2 && r >= 2).then_some(2),
                Inline::Italic => (l % 2 == 1 && r % 2 == 1).then_some(1),
                Inline::Code => (l >= 1 && l == r).then_some(l),
            }?;
            Some(n)
        })
        .flatten();
    if let (Some(n), None) = (empty_pair, held[0]) {
        edits = deletions(
            vec![seg0.start - n..seg0.start, seg0.start..seg0.start + n],
            base,
        );
    } else if held.iter().all(Option::is_some) {
        let mut cut = vec![];
        for sp in held.iter().flatten() {
            cut.extend(sp.delimiters());
        }
        cut.dedup();
        edits = deletions(cut, base);
    } else {
        for (seg, h) in segs.iter().zip(&held) {
            if h.is_some() {
                continue;
            }
            let (open, close) = delimiters(style, region.get(seg.clone()).unwrap_or_default());
            let r = seg.start + base..seg.end + base;
            edits.push(TextEdit {
                range: r.start..r.start,
                text: open,
            });
            edits.push(TextEdit {
                range: r.end..r.end,
                text: close,
            });
        }
    }
    if edits.is_empty() {
        return None;
    }
    let wrapping = edits.iter().all(|e| e.range.is_empty());
    let (anchor, caret) = if empty {
        let c = sel.start.max(seg0.start + base);
        if wrapping && seg0.is_empty() {
            // A new empty pair: the caret goes between the delimiters.
            let c = seg0.start + base + open0.len();
            (c, c)
        } else {
            // At the word's start, follow the opening delimiter; elsewhere
            // stay before anything inserted at the caret (the closing one).
            let c = map(&edits, c, c == seg0.start + base);
            (c, c)
        }
    } else {
        let first = seg0.start + base;
        let last = segs.last().map_or(seg0.end, |s| s.end) + base;
        let (s, e) = (map(&edits, first, true), map(&edits, last, false));
        if caret >= sel.end {
            (s, e)
        } else {
            (e, s)
        }
    };
    Some(Outcome {
        edits,
        anchor,
        caret,
    })
}

/// The delimiters that give `text` the style.
fn delimiters(style: Inline, text: &str) -> (String, String) {
    match style {
        Inline::Bold => ("**".into(), "**".into()),
        Inline::Italic => ("*".into(), "*".into()),
        Inline::Strike => ("~~".into(), "~~".into()),
        Inline::Code => {
            // A fence longer than any backtick run inside, padded when the
            // text starts or ends with a backtick.
            let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
            let fence = "`".repeat(longest + 1);
            let pad = if text.starts_with('`') || text.ends_with('`') {
                " "
            } else {
                ""
            };
            (format!("{fence}{pad}"), format!("{pad}{fence}"))
        }
    }
}

/// Remove the delimiters of bold, italic, strikethrough and inline code
/// spans that the selection overlaps (or that hold the caret), keeping
/// their text.
fn clear_formatting(region: &str, base: usize, sel: &Range<usize>) -> Vec<TextEdit> {
    let (ss, se) = (sel.start - base, sel.end - base);
    let hit = |r: &Range<usize>| {
        if ss == se {
            r.start < ss && ss < r.end
        } else {
            r.start < se && ss < r.end
        }
    };
    let mut cut = vec![];
    for sp in styled_spans(region) {
        if hit(&sp.outer) {
            cut.extend(sp.delimiters());
        }
    }
    deletions(cut, base)
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Apply `cmd` to `text` with the selection marked by `{` and `}` (or
    /// a caret `|`), returning the result marked the same way.
    fn run(cmd: Command, marked: &str) -> String {
        let (text, anchor, caret) = unmark(marked);
        run_on(cmd, &text, anchor, caret)
            .map(|(t, a, c)| mark(&t, a, c))
            .unwrap_or_else(|| marked.to_string())
    }

    fn unmark(marked: &str) -> (String, usize, usize) {
        if let Some(c) = marked.find('|') {
            let text = marked.replacen('|', "", 1);
            return (text, c, c);
        }
        let a = marked.find('{').expect("{");
        let text = marked.replacen('{', "", 1);
        let c = text.find('}').expect("}");
        (text.replacen('}', "", 1), a, c)
    }

    fn mark(text: &str, anchor: usize, caret: usize) -> String {
        let mut t = text.to_string();
        if anchor == caret {
            t.insert(caret, '|');
        } else {
            let (s, e) = (anchor.min(caret), anchor.max(caret));
            t.insert(e, '}');
            t.insert(s, '{');
        }
        t
    }

    /// Run on the whole lines the selection touches, as the app does.
    fn run_on(
        cmd: Command,
        text: &str,
        anchor: usize,
        caret: usize,
    ) -> Option<(String, usize, usize)> {
        let (s, e) = (anchor.min(caret), anchor.max(caret));
        let rs = text[..s].rfind('\n').map_or(0, |i| i + 1);
        let re = text[e..].find('\n').map_or(text.len(), |i| e + i);
        let re = if text[..re].ends_with('\r') {
            re - 1
        } else {
            re
        };
        let re = re.max(rs);
        let region = &text[rs..re];
        let out = apply(cmd, region, rs, anchor, caret)?;
        if out.edits.is_empty() {
            return Some((text.to_string(), out.anchor, out.caret));
        }
        let (range, with) = out.splice(region, rs)?;
        let mut t = text.to_string();
        t.replace_range(range, &with);
        Some((t, out.anchor, out.caret))
    }

    #[test]
    fn bold_wraps_and_unwraps() {
        assert_eq!(run(Command::Bold, "a {word} b"), "a **{word}** b");
        assert_eq!(run(Command::Bold, "a **{word}** b"), "a {word} b");
        assert_eq!(run(Command::Bold, "a {**word**} b"), "a {word} b");
        assert_eq!(run(Command::Bold, "a wo|rd b"), "a **wo|rd** b");
        assert_eq!(run(Command::Bold, "a **wo|rd** b"), "a wo|rd b");
        assert_eq!(run(Command::Bold, "a |word b"), "a **|word** b");
        assert_eq!(run(Command::Bold, "a word| b"), "a **word|** b");
        assert_eq!(run(Command::Bold, "a | b"), "a **|** b");
        assert_eq!(run(Command::Bold, "a **|** b"), "a | b");
        // Found by the Neon review: Italic in an empty Bold pair nests.
        assert_eq!(run(Command::Italic, "a **|** b"), "a ***|*** b");
        assert_eq!(run(Command::Italic, "a ***|*** b"), "a **|** b");
        assert_eq!(run(Command::Bold, "a ***|*** b"), "a *|* b");
        assert_eq!(run(Command::Bold, "a __{word}__ b"), "a {word} b");
        // Found in the app: a caret before a heading's `# ` works on the
        // first word, never inside the prefix.
        assert_eq!(run(Command::InlineCode, "|# Title"), "# `|Title`");
        assert_eq!(run(Command::Bold, "|# "), "# **|**");
        assert_eq!(run(Command::Bold, "- |"), "- **|**");
    }

    /// Issue #134: the command that starts bold text and the one that ends
    /// it are the same key, so at the end of the text it must not take the
    /// bold away.
    #[test]
    fn a_caret_at_the_end_of_styled_text_steps_out_of_it() {
        for (cmd, inside, after) in [
            (Command::Bold, "a **word|** b", "a **word**| b"),
            (Command::Bold, "a **two words!|**", "a **two words!**|"),
            (Command::Bold, "a __word|__ b", "a __word__| b"),
            (Command::Italic, "*word|*", "*word*|"),
            (Command::Strikethrough, "~~word|~~", "~~word~~|"),
            (Command::InlineCode, "`word|`", "`word`|"),
            (Command::InlineCode, "`` a`b`| ``", "`` a`b` ``|"),
            // Through the end of what is inside it.
            (Command::Bold, "**a `b|`**", "**a `b`**|"),
            (Command::Strikethrough, "~~**b|**~~", "~~**b**~~|"),
        ] {
            assert_eq!(run(cmd, inside), after);
        }
        // And back in, to go on with it.
        assert_eq!(run(Command::Bold, "a **word**| b"), "a **word|** b");
        assert_eq!(run(Command::InlineCode, "`word`|"), "`word|`");
        // Not at the end: the word loses it, or gets its own.
        assert_eq!(run(Command::Bold, "**|word**"), "|word");
        assert_eq!(run(Command::Bold, "**one| two**"), "one| two");
        assert_eq!(run(Command::Bold, "**one `x|` two**"), "one `x|` two");
    }

    #[test]
    fn leaving_one_of_two_styles_keeps_the_other() {
        assert_eq!(run(Command::Italic, "***word|***"), "***word*|**");
        assert_eq!(run(Command::Bold, "***word*|**"), "***word***|");
        assert_eq!(run(Command::Bold, "***word|***"), "***word**|*");
        assert_eq!(run(Command::Italic, "***word**|*"), "***word***|");
        // The same key goes back, wherever in the run the caret is.
        for text in ["***word***", "___word___"] {
            for cmd in [Command::Bold, Command::Italic] {
                for at in 7..=10 {
                    let (t, _, there) = run_on(cmd, text, at, at).unwrap();
                    assert_ne!(there, at);
                    let (t, _, back) = run_on(cmd, &t, there, there).unwrap();
                    assert_eq!((t.as_str(), back), (text, at), "{cmd:?}");
                }
            }
        }
        // Neon: two spans that only end together are left whole, so what
        // is typed next breaks neither.
        assert_eq!(run(Command::Bold, "**a *b|***"), "**a *b***|");
        assert_eq!(run(Command::Italic, "*a **b|***"), "*a **b***|");
        assert_eq!(run(Command::Italic, "**a *b|***"), "**a *b*|**");
        assert_eq!(run(Command::Bold, "*a **b|***"), "*a **b**|*");
        // What is typed there has the style that was not left.
        let styles = |t: &str, at: &str| {
            let at = t.find(at).unwrap();
            let mut s: Vec<_> = styled_spans(t)
                .into_iter()
                .filter(|sp| sp.inner.contains(&at))
                .map(|sp| format!("{:?}", sp.style))
                .collect();
            s.sort();
            s.join(" ")
        };
        assert_eq!(styles("***word* more**", "word"), "Bold Italic");
        assert_eq!(styles("***word* more**", "more"), "Bold");
        assert_eq!(styles("***word** more*", "word"), "Bold Italic");
        assert_eq!(styles("***word** more*", "more"), "Italic");
    }

    #[test]
    fn a_space_typed_before_leaving_goes_outside() {
        assert_eq!(run(Command::Bold, "a **word |**"), "a **word** |");
        assert_eq!(run(Command::Italic, "*a b  |* c"), "*a b*  | c");
        assert_eq!(run(Command::Bold, "***word |***"), "***word** |*");
        // Neon: a space that is code's, or in text that is bold with it,
        // is not one typed before leaving.
        for text in ["**`` a |``**", "**a |**b**"] {
            let at = text.find('|').unwrap();
            let t = text.replace('|', "");
            let spaces = |t: &str| t.matches(' ').count();
            if let Some((new, ..)) = run_on(Command::Bold, &t, at, at) {
                assert_eq!(spaces(&new), spaces(&t), "{new}");
                assert!(!new.contains("a`` ") && !new.contains("a** "), "{new}");
            }
        }
        // In code it is text.
        assert_eq!(run(Command::InlineCode, "`word |`"), "`word `|");
        assert_eq!(run(Command::Bold, "**a** |"), "**a** **|**");
    }

    #[test]
    fn whitespace_around_a_selection_stays_outside() {
        assert_eq!(run(Command::Bold, "a{ word }b"), "a **{word}** b");
    }

    #[test]
    fn italic_and_bold_nest() {
        assert_eq!(run(Command::Italic, "**{x}**"), "***{x}***");
        assert_eq!(run(Command::Italic, "***{x}***"), "**{x}**");
        assert_eq!(run(Command::Bold, "***{x}***"), "*{x}*");
        assert_eq!(run(Command::Bold, "*{x}*"), "***{x}***");
        assert_eq!(run(Command::Italic, "_{x}_"), "{x}");
    }

    #[test]
    fn strike_and_code() {
        assert_eq!(run(Command::Strikethrough, "{x}"), "~~{x}~~");
        assert_eq!(run(Command::Strikethrough, "~~{x}~~"), "{x}");
        assert_eq!(run(Command::Strikethrough, "~{x}~"), "{x}");
        assert_eq!(run(Command::InlineCode, "{a`b}"), "``{a`b}``");
        assert_eq!(run(Command::InlineCode, "{`a}"), "`` {`a} ``");
        assert_eq!(run(Command::InlineCode, "``{a`b}``"), "{a`b}");
    }

    #[test]
    fn multi_line_selection_wraps_each_line_after_its_prefix() {
        assert_eq!(
            run(Command::Bold, "- {one\n- two}\n"),
            "- **{one**\n- **two}**\n"
        );
        assert_eq!(
            run(Command::Bold, "- **{one**\n- **two}**\n"),
            "- {one\n- two}\n"
        );
        // Mixed: wrap the plain line only.
        assert_eq!(
            run(Command::Bold, "{**one**\ntwo}\n"),
            "{**one**\n**two}**\n"
        );
    }

    #[test]
    fn clear_formatting_removes_inline_delimiters() {
        assert_eq!(
            run(Command::ClearFormatting, "{a **b** *c* ~~d~~ `e` [l](u)}"),
            "{a b c d e [l](u)}"
        );
        assert_eq!(run(Command::ClearFormatting, "x **b|old** y"), "x b|old y");
        assert_eq!(run(Command::ClearFormatting, "x ` |a ` y"), "x |a y");
        assert_eq!(run(Command::ClearFormatting, "***{x}***"), "{x}");
        assert_eq!(run(Command::ClearFormatting, "pl|ain"), "pl|ain");
    }

    #[test]
    fn headings() {
        assert_eq!(run(Command::Heading(2), "Ti|tle"), "## Ti|tle");
        assert_eq!(run(Command::Heading(3), "#  Ti|tle"), "###  Ti|tle");
        assert_eq!(run(Command::Heading(0), "## Ti|tle"), "Ti|tle");
        assert_eq!(run(Command::Heading(2), "## Ti|tle"), "## Ti|tle");
        assert_eq!(run(Command::Heading(1), "- it|em"), "- # it|em");
        assert_eq!(run(Command::Heading(1), "> |"), "> # |");
        assert_eq!(run(Command::Heading(1), "|"), "|");
        assert_eq!(run(Command::Heading(1), "|x"), "# |x");
        // `#hashtag` is not a heading.
        assert_eq!(run(Command::Heading(1), "#ta|g"), "# #ta|g");
    }

    #[test]
    fn blockquote_toggles() {
        assert_eq!(run(Command::Blockquote, "{a\n\nb}\n"), "{> a\n>\n> b}\n");
        assert_eq!(run(Command::Blockquote, "{> a\n>\n> b}\n"), "{a\n\nb}\n");
        assert_eq!(run(Command::Blockquote, "|"), "|");
    }

    #[test]
    fn lists_toggle_and_convert() {
        assert_eq!(run(Command::BulletedList, "{a\nb}"), "{- a\n- b}");
        assert_eq!(run(Command::BulletedList, "{- a\n* b}"), "{a\nb}");
        assert_eq!(run(Command::NumberedList, "{a\nb}"), "{1. a\n2. b}");
        assert_eq!(run(Command::NumberedList, "{- a\n- b}"), "{1. a\n2. b}");
        assert_eq!(run(Command::BulletedList, "{1. a\n2) b}"), "{- a\n- b}");
        assert_eq!(run(Command::TaskList, "{a\n- b}"), "{- [ ] a\n- [ ] b}");
        assert_eq!(run(Command::TaskList, "{- [ ] a\n- [x] b}"), "{a\nb}");
        assert_eq!(run(Command::BulletedList, "- [x] a|"), "- a|");
        assert_eq!(run(Command::TaskList, "-|"), "- [ ] |");
        assert_eq!(run(Command::BulletedList, "  > |x"), "  > - |x");
        assert_eq!(run(Command::BulletedList, "|"), "|");
        // A thematic break is not a list item.
        assert_eq!(run(Command::BulletedList, "--|-"), "- --|-");
    }

    #[test]
    fn indent_and_outdent_list_items() {
        assert_eq!(run(Command::Indent, "- a\n- |b"), "- a\n  - |b");
        assert_eq!(run(Command::Indent, "1. a\n2. |b"), "1. a\n   2. |b");
        assert_eq!(run(Command::Outdent, "- a\n  - |b"), "- a\n- |b");
        assert_eq!(run(Command::Outdent, "- a\n\t- |b"), "- a\n- |b");
        assert_eq!(run(Command::Outdent, "- |b"), "- |b");
        // Found by the Neon review: a 3+ digit marker made `clamp` panic.
        assert_eq!(
            run(Command::Indent, "100. a\n101. |b"),
            "100. a\n     101. |b"
        );
        assert_eq!(
            run(Command::Outdent, "100. a\n     101. |b"),
            "100. a\n101. |b"
        );
        assert_eq!(run(Command::Indent, "plain|"), "plain|");
        assert_eq!(run(Command::Indent, "> - |a"), ">   - |a");
    }

    #[test]
    fn crlf_lines_keep_their_terminators() {
        assert_eq!(
            run(Command::BulletedList, "{a\r\nb}\r\nc\r\n"),
            "{- a\r\n- b}\r\nc\r\n"
        );
        assert_eq!(run(Command::Bold, "{a\r\nb}\r\n"), "**{a**\r\n**b}**\r\n");
    }

    #[test]
    fn bad_offsets_are_refused() {
        // Found by the Neon review: offsets near usize::MAX overflowed.
        let m = usize::MAX - 2;
        assert_eq!(apply(Command::Bold, "hello", m, m, m), None);
        let out = Outcome {
            edits: vec![TextEdit {
                range: 1..2,
                text: String::new(),
            }],
            anchor: 0,
            caret: 0,
        };
        assert_eq!(out.splice("abc", 5), None);
        assert_eq!(out.splice("a", 0), None);
        let r = "é x";
        assert_eq!(apply(Command::Bold, r, 0, 1, 1), None);
        assert_eq!(apply(Command::Bold, r, 10, 0, 0), None);
        assert_eq!(apply(Command::Bold, r, 0, 0, 99), None);
    }

    fn piece() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![
            "word", " ", "é", "日本", "\n", "\r\n", "\n\n", "- ", "* ", "1. ", "100. ", "> ", "# ",
            "### ", "[ ] ", "[x] ", "**", "*", "_", "~~", "`", "``", "\t", "  ", "---",
        ])
    }

    fn command() -> impl Strategy<Value = Command> {
        prop::sample::select(vec![
            Command::Bold,
            Command::Italic,
            Command::Strikethrough,
            Command::InlineCode,
            Command::ClearFormatting,
            Command::Heading(0),
            Command::Heading(1),
            Command::Heading(4),
            Command::Blockquote,
            Command::BulletedList,
            Command::NumberedList,
            Command::TaskList,
            Command::Indent,
            Command::Outdent,
        ])
    }

    fn snap(t: &str, mut o: usize) -> usize {
        o = o.min(t.len());
        while !t.is_char_boundary(o) {
            o -= 1;
        }
        o
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(4000)
        ))]
        /// Every command is a set of small edits inside the selected lines
        /// that never touch a line break: everything else, CRLFs included,
        /// is Untouched Text and stays byte for byte (ADR-0002). The new
        /// selection is valid in the new text.
        #[test]
        fn edits_stay_in_the_selected_lines(
            parts in prop::collection::vec(piece(), 0..24),
            a in 0usize..200, b in 0usize..200, cmd in command(),
        ) {
            let text: String = parts.concat();
            let (anchor, caret) = (snap(&text, a), snap(&text, b));
            let (s, e) = (anchor.min(caret), anchor.max(caret));
            let rs = text[..s].rfind('\n').map_or(0, |i| i + 1);
            let re = text[e..].find('\n').map_or(text.len(), |i| e + i);
            let re = if text[..re].ends_with('\r') && re > e { re - 1 } else { re };
            let region = &text[rs..re];
            let Some(out) = apply(cmd, region, rs, anchor, caret) else {
                return Ok(());
            };
            let mut prev_end = rs;
            for ed in &out.edits {
                prop_assert!(prev_end <= ed.range.start && ed.range.start <= ed.range.end);
                prop_assert!(ed.range.end <= re);
                prop_assert!(text.is_char_boundary(ed.range.start) && text.is_char_boundary(ed.range.end));
                let removed = &text[ed.range.clone()];
                prop_assert!(!removed.contains(['\n', '\r']), "{:?} removes a line break", cmd);
                prop_assert!(!ed.text.contains(['\n', '\r']));
                prev_end = ed.range.end;
            }
            if out.edits.is_empty() {
                // Only the caret moves.
                prop_assert!(out.anchor == out.caret && (rs..=re).contains(&out.caret));
                prop_assert!(text.is_char_boundary(out.caret));
                return Ok(());
            }
            let (range, with) = out.splice(region, rs).unwrap();
            let mut new = text.clone();
            new.replace_range(range.clone(), &with);
            // Outside the edits, the bytes are the old ones in order.
            let mut kept = String::new();
            let mut at = 0;
            for ed in &out.edits {
                kept.push_str(&text[at..ed.range.start]);
                kept.push_str(&ed.text);
                at = ed.range.end;
            }
            kept.push_str(&text[at..]);
            prop_assert_eq!(&new, &kept);
            prop_assert_eq!(new.matches('\n').count(), text.matches('\n').count());
            prop_assert_eq!(new.matches("\r\n").count(), text.matches("\r\n").count());
            prop_assert!(new.is_char_boundary(out.anchor) && out.anchor <= new.len());
            prop_assert!(new.is_char_boundary(out.caret) && out.caret <= new.len());
        }

        /// The one-sweep `holders` finds the same span as trying every
        /// span for every segment.
        #[test]
        fn holders_match_a_full_search(
            parts in prop::collection::vec(prop::sample::select(vec![
                "**", "*", "_", "a", " ", "~~", "`", "\n",
            ]), 0..30),
            cuts in prop::collection::vec((0usize..60, 0usize..6), 0..6),
            style in prop::sample::select(vec![Inline::Bold, Inline::Italic, Inline::Strike, Inline::Code]),
        ) {
            let text: String = parts.concat();
            let mut spans: Vec<Styled> = styled_spans(&text)
                .into_iter()
                .filter(|sp| sp.style == style)
                .collect();
            spans.sort_by_key(|sp| (sp.outer.start, std::cmp::Reverse(sp.outer.end)));
            let mut segs: Vec<Range<usize>> = cuts
                .iter()
                .map(|&(a, n)| {
                    let a = a.min(text.len());
                    a..(a + n).min(text.len())
                })
                .collect();
            segs.sort_by_key(|r| (r.start, r.end));
            let fast = holders(&spans, &segs);
            for (seg, got) in segs.iter().zip(fast) {
                let want = spans
                    .iter()
                    .filter(|sp| {
                        if seg.is_empty() {
                            sp.outer.start < seg.start && seg.start < sp.outer.end
                        } else {
                            sp.outer.start <= seg.start && seg.end <= sp.outer.end
                        }
                    })
                    .min_by_key(|sp| sp.outer.len());
                prop_assert_eq!(got, want, "{:?} in {:?}", seg, text);
            }
        }

        /// On plain words, an inline or line toggle applied twice gives the
        /// original text back.
        #[test]
        fn toggles_undo_themselves_on_plain_text(
            words in prop::collection::vec(prop::sample::select(vec!["alpha", "b", "é", "日本"]), 1..4),
            lines in 1usize..4,
            a in 0usize..60, b in 0usize..60,
            cmd in prop::sample::select(vec![
                Command::Bold, Command::Italic, Command::Strikethrough, Command::InlineCode,
                Command::Blockquote, Command::BulletedList, Command::NumberedList,
                Command::TaskList,
            ]),
            crlf in any::<bool>(),
        ) {
            let nl = if crlf { "\r\n" } else { "\n" };
            let line = words.join(" ");
            let text = vec![line; lines].join(nl);
            let (anchor, caret) = (snap(&text, a), snap(&text, b));
            // A caret between two words has no word to wrap.
            prop_assume!(anchor != caret || {
                let c = text[..anchor].chars().next_back();
                let d = text[anchor..].chars().next();
                c.is_some_and(is_word) || d.is_some_and(is_word)
            });
            // At the end of a word, the second one leaves the style.
            let leaves = anchor == caret
                && !text[caret..].chars().next().is_some_and(is_word)
                && cmd.is_inline();
            // Inline toggles must select something on the line they touch.
            if let Some((once, a1, c1)) = run_on(cmd, &text, anchor, caret) {
                let (twice, _, _) = run_on(cmd, &once, a1, c1).expect("second toggle");
                prop_assert_eq!(twice, if leaves { once } else { text });
            }
        }
    }
}
