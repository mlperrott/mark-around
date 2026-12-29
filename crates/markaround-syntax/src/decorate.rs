//! Live Preview decorations for one top-level block: which byte ranges are
//! styled, and which are Markdown syntax (delimiters and block prefixes) to
//! hide or dim until the caret reaches them. Everything comes from
//! pulldown-cmark's offsets (ADR-0003); nothing here changes the text.

use crate::references::LinkDefs;
use crate::{dialect_options, front_matter, FrontMatter};
use pulldown_cmark::{
    BlockQuoteKind, BrokenLink, CodeBlockKind, Event, LinkType, Parser, Tag, TagEnd,
};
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
    /// A block quote, or a GitHub alert (`> [!NOTE]`) of the given kind.
    Quote(Option<Alert>),
    /// An alert's label (`NOTE` in `> [!NOTE]`).
    AlertLabel(Alert),
    /// A fenced or indented code block.
    CodeBlock,
    /// A thematic break (`---`), drawn as a rule.
    Rule,
    /// The alt text of an inline image, drawn as a chip in its place.
    ImageAlt,
    /// A numbered list item's marker (`1.`), coloured in Source Mode.
    ListNumber,
    /// A footnote's label, in a reference or at its definition's start.
    Note,
}

/// The kind of a GitHub alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Alert {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl Alert {
    /// Every kind, in GitHub's order.
    pub const ALL: [Alert; 5] = [
        Alert::Note,
        Alert::Tip,
        Alert::Important,
        Alert::Warning,
        Alert::Caution,
    ];

    /// The word in its `[!KIND]` marker.
    pub fn keyword(self) -> &'static str {
        match self {
            Alert::Note => "NOTE",
            Alert::Tip => "TIP",
            Alert::Important => "IMPORTANT",
            Alert::Warning => "WARNING",
            Alert::Caution => "CAUTION",
        }
    }
}

impl From<BlockQuoteKind> for Alert {
    fn from(k: BlockQuoteKind) -> Self {
        match k {
            BlockQuoteKind::Note => Alert::Note,
            BlockQuoteKind::Tip => Alert::Tip,
            BlockQuoteKind::Important => Alert::Important,
            BlockQuoteKind::Warning => Alert::Warning,
            BlockQuoteKind::Caution => Alert::Caution,
        }
    }
}

/// What a block prefix is drawn as, when it is not revealed, instead of
/// being hidden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Glyph {
    /// A bullet list marker (`-`, `*`, `+`).
    Bullet,
    /// A task list checkbox (`[ ]`, `[x]`).
    Checkbox { checked: bool },
    /// The `![` of an inline image: a picture sign before its alt text.
    Image,
    /// A `<br>` in a table cell: a line break.
    Break,
    /// A digit of a footnote's number, raised.
    Raised(u8),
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
    /// When the caret is anywhere in this block (or at either end of it),
    /// or a selection overlaps it: a fenced code block's fences, a table
    /// cell's line breaks.
    Block(Range<usize>),
}

/// Markdown syntax that Live Preview hides or dims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub range: Range<usize>,
    pub reveal: Reveal,
    /// Hidden when not revealed; otherwise only dimmed.
    pub hide: bool,
    /// Drawn as this glyph when not revealed (takes precedence over `hide`).
    pub glyph: Option<Glyph>,
}

/// A link and where it points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// The whole link, syntax included.
    pub range: Range<usize>,
    pub dest: String,
}

/// An image (`![alt](dest)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// The image, syntax included.
    pub range: Range<usize>,
    pub dest: String,
    /// The alt text, as plain text.
    pub alt: String,
    /// The whole of a top-level paragraph of one line (a link around it
    /// aside): drawn as a block under its line, its syntax hidden on the
    /// whole line until the caret is on it. Otherwise (in running text, a
    /// list or a quote) it is drawn inline, as its alt text in a chip.
    pub block: bool,
    /// Where the link the image is the whole text of points.
    pub link: Option<String>,
}

/// A footnote's reference (`[^1]`), or the start of its definition
/// (`[^1]:`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub range: Range<usize>,
    pub label: String,
    pub definition: bool,
}

/// Math: `$…$` in a line, or `$$…$$`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Math {
    /// Its dollars included.
    pub range: Range<usize>,
    /// The TeX between them, without the prefixes of the quotes or list
    /// items holding it.
    pub source: String,
    /// Between `$$`s.
    pub display: bool,
    /// It has its lines to itself, but for the markers of the quotes and
    /// list items holding it: drawn as a block in their place. Otherwise it
    /// is drawn in its line of text.
    pub block: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Decorations {
    /// Sorted by start.
    pub spans: Vec<Span>,
    /// Sorted by start. A mark never spans a line break.
    pub marks: Vec<Mark>,
    /// The longest inline span, so a line can find the inline spans that
    /// reach it with a binary search.
    pub max_inline_len: usize,
    /// Sorted by start.
    pub links: Vec<Link>,
    /// Sorted by start.
    pub images: Vec<Image>,
    /// Sorted by start.
    pub fences: Vec<FencedCode>,
    /// Sorted by start.
    pub notes: Vec<Note>,
    /// Sorted by start.
    pub lazy: Vec<LazyLine>,
    /// Sorted by start.
    pub maths: Vec<Math>,
}

/// A line of a list item's paragraph that is not indented as the item's
/// text is, but is part of it all the same (a lazy continuation line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LazyLine {
    /// The start of the line.
    pub start: usize,
    /// What it lacks before it to line up with the item's text: the item's
    /// indent and marker, or its checkbox (`[ ]`) alone.
    pub lead: String,
}

/// A fenced code block: where its fences and code are, so Live Preview can
/// draw its opening fence as a header row with a language badge, and its
/// code can be copied without the fences.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FencedCode {
    /// From the start of the opening fence's line (any indent, list marker
    /// or quote marker before the fence included) to the end of the
    /// closing fence. Unclosed, to the end of the block's last line, or at
    /// the top level to the end of the Document, so a caret on the empty
    /// last line is still in it. Its fences are revealed while the caret
    /// is in it.
    pub range: Range<usize>,
    /// The opening fence, info string included, to the end of its line
    /// (no line break).
    pub open: Range<usize>,
    /// The closing fence, to the end of its line; None when unclosed.
    pub close: Option<Range<usize>>,
    /// The first word of the info string, as written: the language badge.
    /// For Front Matter, its language's name (`YAML`, `TOML`).
    pub lang: Option<String>,
    /// The Document's Front Matter: its fences always show, dimmed, and
    /// its badge always shows.
    pub front_matter: bool,
    /// The code: each line's text without the prefixes of the quotes or
    /// list items holding it, with its line ending as in the file. Empty
    /// for an empty block.
    pub code: Vec<CodePiece>,
}

/// A piece of a fenced code block's code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodePiece {
    /// Text of the Document, as written.
    Slice(Range<usize>),
    /// Spaces the file has as part of a tab: the rest of a tab whose first
    /// columns are the indent of the fence, list item or quote holding
    /// the code. Written out, as the code's own indent.
    Spaces(usize),
}

impl CodePiece {
    /// The Document text, for a [`CodePiece::Slice`].
    pub fn slice(&self) -> Option<&Range<usize>> {
        match self {
            CodePiece::Slice(r) => Some(r),
            CodePiece::Spaces(_) => None,
        }
    }
}

impl FencedCode {
    /// The caret is in the block (fences included, either end too), or the
    /// selection overlaps it: its fences show as text.
    pub fn holds(&self, caret: usize, sel: &Range<usize>) -> bool {
        let r = &self.range;
        (r.start <= caret && caret <= r.end) || (sel.start < r.end && sel.end > r.start)
    }

    /// The code as one string, reading the Document's text with `slice`;
    /// None if it fails for any piece.
    pub fn code_with<S: AsRef<str>>(
        &self,
        mut slice: impl FnMut(Range<usize>) -> Option<S>,
    ) -> Option<String> {
        let mut code = String::new();
        for p in &self.code {
            match p {
                CodePiece::Slice(r) => code.push_str(slice(r.clone())?.as_ref()),
                CodePiece::Spaces(n) => code.extend(std::iter::repeat_n(' ', *n)),
            }
        }
        Some(code)
    }

    /// The code as one string, from the text the decorations were made of.
    pub fn code_in(&self, text: &str) -> String {
        self.code_with(|r| text.get(r)).unwrap_or_default()
    }
}

impl Style {
    /// Inline styles live inside one paragraph or heading; the others
    /// cover whole blocks.
    pub fn is_inline(self) -> bool {
        !matches!(
            self,
            Style::Heading(_) | Style::Quote(_) | Style::CodeBlock | Style::Rule
        )
    }
}

struct Frame {
    range: Range<usize>,
    /// The extent of the frame's children, once one is seen.
    inner: Option<Range<usize>>,
    /// A fenced (not indented) code block.
    fenced: bool,
    /// Nested inside a container (quote or list item).
    nested: bool,
    tag: FrameTag,
    /// A list item's task checkbox.
    task: Option<Range<usize>>,
    /// A paragraph.
    paragraph: bool,
}

enum FrameTag {
    /// A block quote.
    Quote,
    /// A list.
    List,
    /// A list item in a bullet (not numbered) list.
    BulletItem,
    /// A list item in a numbered list.
    NumberedItem,
    /// A GitHub alert.
    Alert(Alert),
    Other,
}

impl FrameTag {
    fn is_container(&self) -> bool {
        !matches!(self, FrameTag::Other)
    }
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

/// Runs of `c` at the start and end of `r` (backticks of a code span).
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
/// Document are plain text: see [`decorate_with`]. At `base` 0, `text` starts the Document,
/// so it may start with Front Matter.
pub fn decorate(text: &str, base: usize) -> Decorations {
    decorate_with(text, base, &[], &LinkDefs::default())
}

/// [`decorate`], told the labels of footnotes defined elsewhere in the
/// Document: `[^1]` is a reference only if its footnote is defined, and is
/// text otherwise, as on GitHub. Only the labels in `text` matter
/// ([`note_labels`]). `defs` is where its reference links lead.
pub fn decorate_with(text: &str, base: usize, labels: &[&str], defs: &LinkDefs) -> Decorations {
    let Some(fm) = front_matter(text).filter(|_| base == 0) else {
        return decorate_fragment(text, base, labels, defs);
    };
    let mut d = front_matter_decorations(text, &fm);
    let end = fm.range.end;
    let rest = decorate_fragment(text.get(end..).unwrap_or_default(), end, labels, defs);
    // The rest lies after the Front Matter, so each list stays sorted.
    d.spans.extend(rest.spans);
    d.marks.extend(rest.marks);
    d.links.extend(rest.links);
    d.images.extend(rest.images);
    d.fences.extend(rest.fences);
    d.notes.extend(rest.notes);
    d.lazy.extend(rest.lazy);
    d.maths.extend(rest.maths);
    d.max_inline_len = rest.max_inline_len;
    d
}

/// Front Matter, drawn as a dimmed code block in its language: its fences
/// always show, dimmed (no line is hidden), and its badge names the
/// language.
fn front_matter_decorations(text: &str, fm: &FrontMatter) -> Decorations {
    // Where `Block::range` starts, so the block and its fences align.
    let block = fm.range.start..fm.close.end;
    // The lines between the fences: from the line after the opening one.
    let from = text
        .get(fm.open.end..)
        .and_then(|s| s.find('\n'))
        .map_or(fm.close.start, |i| fm.open.end + i + 1)
        .min(fm.close.start);
    let inside = from..fm.close.start;
    let mut code = vec![];
    let mut at = inside.start;
    for line in text
        .get(inside.clone())
        .unwrap_or_default()
        .split_inclusive('\n')
    {
        code.push(CodePiece::Slice(at..at + line.len()));
        at += line.len();
    }
    let marks = [&fm.open, &fm.close]
        .into_iter()
        .map(|r| Mark {
            range: r.clone(),
            reveal: Reveal::Block(block.clone()),
            hide: false,
            glyph: None,
        })
        .collect();
    Decorations {
        spans: vec![Span {
            range: block.clone(),
            style: Style::CodeBlock,
        }],
        marks,
        fences: vec![FencedCode {
            range: block,
            open: fm.open.clone(),
            close: Some(fm.close.clone()),
            lang: Some(fm.kind.name().to_owned()),
            front_matter: true,
            code,
        }],
        ..Default::default()
    }
}

/// The labels in `text` that may be a footnote's: what is in `[^...]`, as
/// written.
pub fn note_labels(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices("[^").filter_map(|(at, open)| {
        let rest = text.get(at + open.len()..)?;
        rest.get(..label_end(rest)?).filter(|l| !l.is_empty())
    })
}

/// Where the `]` closing the label that `s` starts with is, on its line; one
/// after a backslash is part of the label.
fn label_end(s: &str) -> Option<usize> {
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        match c {
            '\r' | '\n' => return None,
            ']' if !escaped => return Some(i),
            _ => escaped = c == '\\' && !escaped,
        }
    }
    None
}

/// How a footnote's label is matched: without regard to case.
pub fn note_key(label: &str) -> String {
    label.to_lowercase()
}

fn decorate_fragment(text: &str, base: usize, labels: &[&str], defs: &LinkDefs) -> Decorations {
    let mut d = Decorations::default();
    if text.is_empty() {
        return d;
    }
    // The parser is shown a definition of each label the text uses, after
    // the text. Only then: a line break after the text's last line changes
    // how that line reads (`* [ ]` becomes a task).
    let here: std::collections::HashSet<String> = note_labels(text).map(note_key).collect();
    let labels: Vec<&&str> = labels
        .iter()
        .filter(|l| here.contains(&note_key(l)))
        .collect();
    let defined = (!labels.is_empty()).then(|| {
        let mut s = format!("{text}\n\n");
        for l in labels {
            s.push_str(&format!("[^{l}]: x\n\n"));
        }
        s
    });
    let parsed = defined.as_deref().unwrap_or(text);
    let mut stack: Vec<Frame> = vec![];
    let mut quote_depth = 0usize;
    // Every quote inside the current outermost quote, itself included.
    let mut quotes: Vec<Range<usize>> = vec![];
    // For each open list: whether it is numbered.
    let mut numbered: Vec<bool> = vec![];
    // The open links (range, destination) and images (destination, alt).
    let mut links: Vec<(Range<usize>, String)> = vec![];
    let mut images: Vec<(String, String)> = vec![];
    // The text of the open fenced code block, line by line.
    let mut code: Vec<CodePiece> = vec![];
    // The table cell the events are in.
    let mut cell: Option<Range<usize>> = None;
    let inline = |d: &mut Decorations, range: Range<usize>, token: &Range<usize>| {
        push_split(text, d, range, Reveal::Token(token.clone()), true);
    };
    let line_mark = |d: &mut Decorations, range: Range<usize>, hide: bool| {
        push_split(text, d, range, Reveal::Line, hide);
    };
    let mut elsewhere = |l: BrokenLink<'_>| {
        let dest = defs.get(&l.reference)?.to_owned();
        Some((dest.into(), "".into()))
    };
    let room = std::cell::Cell::new(text.len().max(100_000));
    // The first definition in the Document counts, over one in this block.
    let first = |kind: LinkType, label: &str, dest: &str| {
        let named = matches!(
            kind,
            LinkType::Reference | LinkType::Collapsed | LinkType::Shortcut
        );
        // As much as the parser itself copies, however long `dest` is.
        let first = defs.get(label).filter(|d| named && d.len() <= room.get());
        room.set(room.get() - first.map_or(0, str::len));
        first.unwrap_or(dest).to_owned()
    };
    let parser =
        Parser::new_with_broken_link_callback(parsed, dialect_options(), Some(&mut elsewhere));
    for (ev, r) in parser.into_offset_iter() {
        if stack.is_empty() && r.start >= text.len() {
            break;
        }
        let mut r = r.start.min(text.len())..r.end.min(text.len());
        // It comes without the `[]` it ends in.
        if let Event::Start(Tag::Link { link_type, .. } | Tag::Image { link_type, .. }) = &ev {
            let rest = text.get(r.end..).unwrap_or_default();
            let collapsed = matches!(link_type, LinkType::Collapsed | LinkType::CollapsedUnknown);
            if collapsed && rest.starts_with("[]") {
                r.end += 2;
            }
        }
        // Every event widens its parent's child extent. An End event's
        // frame is its own, so it widens the frame below once popped.
        if !matches!(ev, Event::End(_)) {
            if let Some(parent) = stack.last_mut() {
                widen(&mut parent.inner, &r);
            }
        }
        // Line breaks inside these come as no event of their own.
        if matches!(
            ev,
            Event::Code(_) | Event::InlineMath(_) | Event::DisplayMath(_) | Event::InlineHtml(_)
        ) {
            let source = text.get(r.clone()).unwrap_or("");
            let breaks = source.match_indices('\n').map(|(i, _)| r.start + i);
            d.lazy
                .extend(breaks.filter_map(|at| lazy_line(text, at, &stack)));
        }
        match ev {
            Event::Start(tag) => {
                if let Tag::BlockQuote(_) = tag {
                    if quote_depth == 0 {
                        quotes.clear();
                    }
                    quote_depth += 1;
                }
                if let Tag::TableCell = tag {
                    cell = Some(r.clone());
                }
                let nested = stack.iter().any(|f| f.tag.is_container());
                let tag_kind = match &tag {
                    Tag::BlockQuote(Some(k)) => FrameTag::Alert((*k).into()),
                    Tag::BlockQuote(None) => FrameTag::Quote,
                    Tag::List(_) => FrameTag::List,
                    // The list's own frame records whether it is numbered.
                    Tag::Item if numbered.last() == Some(&false) => FrameTag::BulletItem,
                    Tag::Item => FrameTag::NumberedItem,
                    _ => FrameTag::Other,
                };
                if let Tag::List(first) = &tag {
                    numbered.push(first.is_some());
                }
                // An email autolink's destination has no `mailto:`: it is
                // not a link to follow.
                if let Tag::Link {
                    link_type,
                    dest_url,
                    id,
                    ..
                } = &tag
                {
                    let dest = first(*link_type, id, dest_url);
                    if *link_type != LinkType::Email {
                        d.links.push(Link {
                            range: r.clone(),
                            dest: dest.clone(),
                        });
                    }
                    links.push((r.clone(), dest));
                }
                if let Tag::FootnoteDefinition(label) = &tag {
                    note_start(text, r.start, label, &mut d);
                }
                if let Tag::Image {
                    link_type,
                    dest_url,
                    id,
                    ..
                } = &tag
                {
                    images.push((first(*link_type, id, dest_url), String::new()));
                }
                stack.push(Frame {
                    range: r,
                    inner: None,
                    fenced: matches!(tag, Tag::CodeBlock(CodeBlockKind::Fenced(_))),
                    nested,
                    tag: tag_kind,
                    task: None,
                    paragraph: matches!(tag, Tag::Paragraph),
                });
            }
            Event::End(end) => {
                let Some(f) = stack.pop() else { continue };
                if let Some(parent) = stack.last_mut() {
                    widen(&mut parent.inner, &f.range);
                }
                if let TagEnd::TableCell = end {
                    cell = None;
                }
                if let TagEnd::List(_) = end {
                    numbered.pop();
                }
                if let TagEnd::Link = end {
                    links.pop();
                }
                if let TagEnd::Image = end {
                    if let Some((dest, alt)) = images.pop() {
                        image_marks(text, &f, dest, alt, (links.last(), &stack), &mut d);
                    }
                    continue;
                }
                if let TagEnd::Item = end {
                    item_marks(text, &f, &mut d);
                }
                if let FrameTag::Alert(kind) = f.tag {
                    alert_label(text, &f.range, kind, &mut d);
                }
                if let TagEnd::Table = end {
                    pipe_escapes(text, &f.range, &mut d.marks);
                }
                if let TagEnd::BlockQuote(_) = end {
                    quote_depth = quote_depth.saturating_sub(1);
                    quotes.push(f.range.clone());
                    // The outermost quote's scan covers nested markers:
                    // on each line, one per quote holding that line.
                    if quote_depth == 0 {
                        quote_marks(text, &f.range, &quotes, &mut d.marks);
                    }
                }
                let r = f.range;
                let style = match end {
                    TagEnd::Strong => Some(Style::Strong),
                    TagEnd::Emphasis => Some(Style::Emphasis),
                    TagEnd::Strikethrough => Some(Style::Strikethrough),
                    TagEnd::Link => Some(Style::Link),
                    // A heading inside a quote or list is drawn bold at the
                    // normal size: only top-level headings get taller lines.
                    TagEnd::Heading(_) if f.nested => Some(Style::Strong),
                    TagEnd::Heading(level) => Some(Style::Heading(level as u8)),
                    TagEnd::BlockQuote(kind) => Some(Style::Quote(kind.map(Alert::from))),
                    TagEnd::CodeBlock => Some(Style::CodeBlock),
                    _ => None,
                };
                // A setext heading's style stops before its underline.
                let span_range = match (&end, &f.inner) {
                    (TagEnd::Heading(_), Some(inner)) if is_setext(text, inner, &r) => {
                        r.start..inner.end
                    }
                    // A quote's bar stops at its last line, not on the
                    // empty line its trailing break leads to.
                    (TagEnd::BlockQuote(_), _) => trim_newlines(text, r.clone()),
                    _ => r.clone(),
                };
                if let Some(style) = style {
                    d.spans.push(Span {
                        range: span_range,
                        style,
                    });
                }
                if matches!(end, TagEnd::CodeBlock) && f.fenced {
                    let code = std::mem::take(&mut code);
                    fence_marks(text, &r, code, !f.nested, &mut d);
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
                        line_mark(&mut d, after, !is_setext(text, &inner, &r));
                    }
                    _ => {}
                }
            }
            Event::Text(t) if stack.last().is_some_and(|f| f.fenced) => {
                if r.is_empty() {
                    // The columns of a tab past the indent the container
                    // takes come as spaces that are not in the text.
                    if t.bytes().all(|b| b == b' ') && !t.is_empty() {
                        code.push(CodePiece::Spaces(t.len()));
                    }
                    continue;
                }
                // A CRLF line ending comes as its `\n` alone: keep the `\r`.
                let crlf = r.start > 0 && text.get(r.start - 1..r.start + 1) == Some("\r\n");
                code.push(CodePiece::Slice(if crlf { r.start - 1..r.end } else { r }));
            }
            // An image's alt text is plain text, whatever its syntax.
            Event::Text(t) | Event::Code(t) | Event::InlineMath(t) if !images.is_empty() => {
                if let Some((_, alt)) = images.last_mut() {
                    alt.push_str(&t);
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
            // Its dollars are part of it: it is drawn whole, or shows as
            // its source.
            Event::InlineMath(ref t) | Event::DisplayMath(ref t) => {
                let display = matches!(ev, Event::DisplayMath(_));
                d.maths.push(Math {
                    source: t.to_string(),
                    display,
                    block: display && alone(text, &r, stack.last()),
                    range: r.clone(),
                });
                d.spans.push(Span {
                    range: r,
                    style: Style::Math,
                });
            }
            Event::TaskListMarker(checked) => {
                // The range can start with the spaces after the list
                // marker; the checkbox is the `[ ]` alone.
                let lead = text
                    .get(r.clone())
                    .map_or(0, |s| s.len() - s.trim_start_matches([' ', '\t']).len());
                let r = r.start + lead..r.end;
                // In a loose list the checkbox is inside the item's paragraph.
                let item = stack
                    .iter_mut()
                    .rev()
                    .find(|f| matches!(f.tag, FrameTag::BulletItem | FrameTag::NumberedItem));
                if let Some(item) = item {
                    item.task = Some(r.clone());
                }
                d.marks.push(Mark {
                    range: r,
                    reveal: Reveal::Line,
                    hide: false,
                    glyph: Some(Glyph::Checkbox { checked }),
                });
            }
            Event::FootnoteReference(label) if images.is_empty() => {
                note_marks(text, &r, 1, Reveal::Token(r.clone()), &mut d);
                d.notes.push(Note {
                    range: r,
                    label: label.to_string(),
                    definition: false,
                });
            }
            Event::InlineHtml(tag) if is_br(&tag) => {
                if let Some(cell) = &cell {
                    d.marks.push(Mark {
                        range: r,
                        reveal: Reveal::Block(cell.clone()),
                        hide: false,
                        glyph: Some(Glyph::Break),
                    });
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                d.lazy.extend(lazy_line(text, r.start, &stack));
            }
            Event::Rule => {
                let r = trim_newlines(text, r);
                d.spans.push(Span {
                    range: r.clone(),
                    style: Style::Rule,
                });
                line_mark(&mut d, r, true);
            }
            _ => {}
        }
    }
    if defined.is_some() && d.fences.iter().any(|f| f.close.is_none()) {
        // An unclosed fence took in the definitions after the text.
        let plain = decorate_fragment(text, 0, &[], defs);
        d.fences = plain.fences;
    }
    for s in &mut d.spans {
        s.range = s.range.start + base..s.range.end + base;
    }
    for m in &mut d.marks {
        m.range = m.range.start + base..m.range.end + base;
        if let Reveal::Token(t) | Reveal::Block(t) = &mut m.reveal {
            *t = t.start + base..t.end + base;
        }
    }
    for l in &mut d.links {
        l.range = l.range.start + base..l.range.end + base;
    }
    for i in &mut d.images {
        i.range = i.range.start + base..i.range.end + base;
    }
    let shift = |r: &mut Range<usize>| *r = r.start + base..r.end + base;
    for f in &mut d.fences {
        shift(&mut f.range);
        shift(&mut f.open);
        f.close.iter_mut().for_each(shift);
        for p in &mut f.code {
            if let CodePiece::Slice(r) = p {
                shift(r);
            }
        }
    }
    for n in &mut d.notes {
        shift(&mut n.range);
    }
    for l in &mut d.lazy {
        l.start += base;
    }
    for m in &mut d.maths {
        shift(&mut m.range);
    }
    d.maths.sort_by_key(|m| m.range.start);
    d.notes.sort_by_key(|n| n.range.start);
    d.images.sort_by_key(|i| i.range.start);
    d.marks.sort_by_key(|m| m.range.start);
    d.links.sort_by_key(|l| l.range.start);
    d.spans.sort_by_key(|s| s.range.start);
    d.max_inline_len = d
        .spans
        .iter()
        .filter(|s| s.style.is_inline())
        .map(|s| s.range.len())
        .max()
        .unwrap_or(0);
    d
}

/// The math at `r`, in the block `parent`, has its lines to itself.
fn alone(text: &str, r: &Range<usize>, parent: Option<&Frame>) -> bool {
    let Some(parent) = parent.filter(|p| p.paragraph || p.tag.is_container()) else {
        return false;
    };
    let line = |s: &str| s.rfind(['\n', '\r']).map_or(0, |i| i + 1);
    let before = text.get(..r.start).map(|s| s.get(line(s)..).unwrap_or(""));
    let first = parent.inner.as_ref().is_some_and(|i| i.start == r.start)
        // A quote's markers, or an indent.
        || before.is_some_and(|b| b.chars().all(|c| matches!(c, ' ' | '\t' | '>')));
    let after = text.get(r.end..).unwrap_or("");
    let after = after.split(['\n', '\r']).next().unwrap_or("");
    first && after.trim().is_empty()
}

/// The line after the break at `at`, if it is a lazy continuation of the
/// innermost list item of `stack`, the frames open there.
fn lazy_line(text: &str, at: usize, stack: &[Frame]) -> Option<LazyLine> {
    let i = stack
        .iter()
        .rposition(|f| matches!(f.tag, FrameTag::BulletItem | FrameTag::NumberedItem))?;
    let (item, outside) = (&stack[i], &stack[..i]);
    let quotes = outside
        .iter()
        .filter(|f| matches!(f.tag, FrameTag::Quote | FrameTag::Alert(_)))
        .count();
    let rest = text.get(at..)?;
    let eol = rest.find(['\n', '\r'])?;
    let crlf = rest.get(eol..)?.starts_with("\r\n");
    let start = at + eol + 1 + usize::from(crlf);
    let line = past_quotes(text.get(start..)?, quotes);
    let own = line.len() - line.trim_start_matches(' ').len();

    let in_item = item.range.start;
    let item_start = text
        .get(..in_item)?
        .rfind(['\n', '\r'])
        .map_or(0, |i| i + 1);
    // A quote in the item that starts on a later line: its lines are drawn
    // at its bar, without the item's indent (`quote_marks`).
    let mut quoted = stack[i + 1..].iter();
    let later = |f: &Frame| {
        let before = text.get(in_item..f.range.start);
        matches!(f.tag, FrameTag::Quote | FrameTag::Alert(_))
            && before.is_some_and(|b| b.contains(['\n', '\r']))
    };
    if quoted.any(later) {
        return None;
    }
    let text_start = item.inner.as_ref()?.start;
    // An item whose first line has only its marker.
    let first = |r: Range<usize>| text.get(r)?.split(['\n', '\r']).next();
    let plain = |s: &str| s.replace("> ", "").replace('>', "");
    let outer = past_quotes(first(item_start..in_item)?, quotes);
    if outer.trim_start().starts_with("[^") {
        // On the line of a footnote's label, whose width as drawn is not
        // known here.
        return None;
    }
    let mut lead = plain(outer);
    // An item's range starts at its line's indent, before the marker.
    let marker = first(in_item..text_start)?;
    let marker = if lead.is_empty() {
        past_quotes(marker, quotes)
    } else {
        marker
    };
    let spaces = marker.len() - marker.trim_start_matches(' ').len();
    lead.push_str(marker.get(..spaces)?);
    lead.push_str(&match item.task {
        // Its marker is hidden (`item_marks`).
        Some(_) => "[ ] ".to_owned(),
        None => plain(marker.get(spaces..)?),
    });
    if !lead.ends_with([' ', '\t']) {
        lead.push(' ');
    }
    // How far the item's text is indented in the file.
    let columns = past_quotes(first(item_start..text_start)?, quotes);
    let columns = plain(columns).chars().count();
    if line.get(own..)?.starts_with('\t') || own >= columns {
        return None;
    }
    let indent = lead.len() - lead.trim_start_matches(' ').len();
    // The spaces it has are drawn: first those it shares with the indent.
    lead.drain(..own.min(indent));
    for _ in indent..own {
        // Never part of a checkbox, which is one character as drawn.
        if lead.ends_with(']') {
            break;
        }
        lead.pop();
    }
    Some(LazyLine { start, lead })
}

/// `line` after the markers of up to `n` block quotes.
fn past_quotes(line: &str, n: usize) -> &str {
    let mut s = line;
    for _ in 0..n {
        let Some(t) = s.trim_start_matches(' ').strip_prefix('>') else {
            break;
        };
        s = t.strip_prefix(' ').unwrap_or(t);
    }
    s
}

/// The start of a footnote's definition, `[^label]:`, in the line at
/// `start`.
fn note_start(text: &str, start: usize, label: &str, d: &mut Decorations) {
    let Some(rest) = text.get(start..) else {
        return;
    };
    let line = rest.split(['\r', '\n']).next().unwrap_or("");
    let Some(open) = line.find("[^") else {
        return;
    };
    let Some(close) = line.get(open..).and_then(label_end).map(|i| open + i) else {
        return;
    };
    let range = start + open..start + close + 2;
    note_marks(text, &range, 2, Reveal::Line, d);
    d.notes.push(Note {
        range,
        label: label.to_owned(),
        definition: true,
    });
}

/// A footnote's label at `r`, between its `[^` and the `close` bytes that
/// end it. A number is drawn raised, without its brackets; any other label
/// keeps them, as few letters have a raised form.
fn note_marks(text: &str, r: &Range<usize>, close: usize, reveal: Reveal, d: &mut Decorations) {
    let label = r.start + 2..r.end.saturating_sub(close);
    let Some(name) = text.get(label.clone()) else {
        return;
    };
    d.spans.push(Span {
        range: r.clone(),
        style: Style::Note,
    });
    let mut mark = |range: Range<usize>, glyph: Option<Glyph>| {
        if !range.is_empty() {
            d.marks.push(Mark {
                range,
                reveal: reveal.clone(),
                hide: true,
                glyph,
            });
        }
    };
    if name.bytes().all(|b| b.is_ascii_digit()) {
        mark(r.start..label.start, None);
        for (i, b) in name.bytes().enumerate() {
            let at = label.start + i;
            mark(at..at + 1, Some(Glyph::Raised(b - b'0')));
        }
        mark(label.end..r.end, None);
    } else {
        mark(r.start + 1..label.start, None);
        mark(label.end + 1..r.end, None);
    }
}

/// `tag` is a line break: `<br>`, `<br/>` or `<br />`, in any case.
fn is_br(tag: &str) -> bool {
    tag.strip_prefix('<')
        .and_then(|t| t.strip_suffix('>'))
        .map(|t| t.strip_suffix('/').unwrap_or(t).trim_end())
        .is_some_and(|t| t.eq_ignore_ascii_case("br"))
}

/// A setext heading: its text is followed by a line break, then the
/// underline.
fn is_setext(text: &str, inner: &Range<usize>, r: &Range<usize>) -> bool {
    let after = trim_newlines(text, inner.end..r.end);
    text.get(inner.end..after.end)
        .is_some_and(|s| s.contains(['\n', '\r']))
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
                glyph: None,
            });
        }
        at += piece.len() + 1;
    }
}

/// A fenced code block's fences, at `r` (its range from pulldown-cmark),
/// whose code is `code`; `top` when no list or quote holds it. Away from
/// the caret both fences are hidden: the opening one's row becomes the
/// block's header, with a language badge; the closing one's is padding.
/// Their rows stay, so line heights never change.
fn fence_marks(text: &str, r: &Range<usize>, code: Vec<CodePiece>, top: bool, d: &mut Decorations) {
    let Some(f) = fenced_code(text, r, code, top) else {
        return;
    };
    let reveal = Reveal::Block(f.range.clone());
    for fence in std::iter::once(&f.open).chain(&f.close) {
        d.marks.push(Mark {
            range: fence.clone(),
            reveal: reveal.clone(),
            hide: true,
            glyph: None,
        });
    }
    d.fences.push(f);
}

/// `r` without the line breaks at its end.
fn trim_end_newlines(text: &str, r: Range<usize>) -> Range<usize> {
    let s = text.get(r.clone()).unwrap_or("");
    r.start..r.start + s.trim_end_matches(['\r', '\n']).len()
}

/// Where the fences, info string and code of the fenced block at `r` are;
/// `top` when no list or quote holds it.
fn fenced_code(
    text: &str,
    r: &Range<usize>,
    code: Vec<CodePiece>,
    top: bool,
) -> Option<FencedCode> {
    let block = trim_newlines(text, r.clone());
    let s = text.get(block.clone())?;
    let open_start = block.start + s.len() - s.trim_start_matches([' ', '\t']).len();
    let rest = text.get(open_start..block.end)?;
    let ch = rest.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let run = rest.len() - rest.trim_start_matches(ch).len();
    let open_end = open_start + rest.find(['\r', '\n']).unwrap_or(rest.len());
    let lang = text
        .get(open_start + run..open_end)?
        .split_whitespace()
        .next()
        .map(str::to_owned);
    // The opening line, from its start: a caret before the fence, on its
    // indent or on the markers of a list item or quote, is in the block.
    let line_start = text
        .get(..open_start)?
        .rfind(['\r', '\n'])
        .map_or(0, |i| i + 1);
    let last_code = code.iter().rev().find_map(CodePiece::slice);
    // The block's last line closes it if it is not the opening line, holds
    // no code, and is a fence of the same character, at least as long.
    let last = s.rfind(['\r', '\n']).map(|i| block.start + i + 1);
    let close = last
        .filter(|&l| l > open_end && last_code.is_none_or(|c| c.end <= l))
        .and_then(|l| {
            let line = text.get(l..block.end)?;
            let at = line.find(ch)?;
            let fence = line.get(at..)?;
            let n = fence.len() - fence.trim_start_matches(ch).len();
            let closes = n >= run && fence.get(n..).is_some_and(|t| t.trim().is_empty());
            closes.then_some(l + at..block.end)
        });
    let end = if close.is_none() && top {
        // Unclosed at the top level, it runs to the end of the Document:
        // the empty line after its last line break is in it.
        r.end
    } else {
        // An unclosed block's code runs to the end of its container, blank
        // lines included: the block reaches the last of them, but not the
        // line break after it, which may lead out of the container.
        last_code.map_or(block.end, |c| {
            block.end.max(trim_end_newlines(text, c.clone()).end)
        })
    };
    Some(FencedCode {
        range: line_start..end,
        open: open_start..open_end,
        close,
        lang,
        front_matter: false,
        code,
    })
}

/// An image's marks. A block image (see [`Image::block`]) hides its whole
/// line, the link around it included, until the caret is on the line. An
/// inline one shows a picture glyph for its `![`, its alt text in a chip,
/// and hides the rest until the caret enters it.
///
/// `around` is the innermost open link and the frames still open (the
/// image's own is popped).
fn image_marks(
    text: &str,
    f: &Frame,
    dest: String,
    alt: String,
    around: (Option<&(Range<usize>, String)>, &[Frame]),
    d: &mut Decorations,
) {
    let (link, stack) = around;
    let r = &f.range;
    let Some(img) = text.get(r.clone()) else {
        return;
    };
    // A link whose whole text is the image.
    let link = link.filter(|(lr, _)| {
        text.get(lr.clone())
            .and_then(|l| l.strip_prefix('['))
            .and_then(|l| l.strip_prefix(img))
            .is_some_and(|t| t.starts_with("](") || t.starts_with("][") || t == "]")
    });
    let outer = link.map_or(r.clone(), |(lr, _)| lr.clone());
    // The whole of a top-level paragraph, on one line: the paragraph and,
    // if any, the link are the only frames open.
    let alone = match (stack, link) {
        ([p], None) | ([p, _], Some(_)) => {
            p.paragraph
                && text.get(p.range.clone()).map(str::trim) == text.get(outer.clone())
                && text
                    .get(outer.clone())
                    .is_some_and(|o| !o.contains(['\n', '\r']))
        }
        _ => false,
    };
    if alone {
        d.marks.push(Mark {
            range: outer,
            reveal: Reveal::Line,
            hide: true,
            glyph: None,
        });
    } else if img.starts_with("![") {
        let token = Reveal::Token(r.clone());
        d.marks.push(Mark {
            range: r.start..r.start + 2,
            reveal: token,
            hide: false,
            glyph: Some(Glyph::Image),
        });
        let tail = match &f.inner {
            Some(inner) => {
                d.spans.push(Span {
                    range: inner.clone(),
                    style: Style::ImageAlt,
                });
                inner.end..r.end
            }
            None => r.start + 2..r.end,
        };
        push_split(text, d, tail, Reveal::Token(r.clone()), true);
    }
    d.images.push(Image {
        range: r.clone(),
        dest,
        alt,
        block: alone,
        link: link.map(|(_, l)| l.clone()),
    });
}

/// A list item's marker. A bullet becomes a bullet glyph; before a task
/// checkbox the marker is hidden, since the checkbox stands for it. Numbers
/// stay as they are: they are what a rendered list shows.
fn item_marks(text: &str, item: &Frame, d: &mut Decorations) {
    // An item's range starts at its line's indent, before the marker.
    let indent = text
        .get(item.range.clone())
        .map_or(0, |s| s.len() - s.trim_start_matches(' ').len());
    let start = item.range.start + indent;
    if let Some(task) = &item.task {
        push_split(text, d, start..task.start, Reveal::Line, true);
        return;
    }
    if matches!(item.tag, FrameTag::BulletItem)
        && matches!(text.as_bytes().get(start), Some(b'-' | b'*' | b'+'))
    {
        d.marks.push(Mark {
            range: start..start + 1,
            reveal: Reveal::Line,
            hide: false,
            glyph: Some(Glyph::Bullet),
        });
    }
    if matches!(item.tag, FrameTag::NumberedItem) {
        let digits = text
            .get(start..item.range.end)
            .map_or(0, |s| s.bytes().take_while(u8::is_ascii_digit).count());
        if digits > 0 && matches!(text.as_bytes().get(start + digits), Some(b'.' | b')')) {
            d.spans.push(Span {
                range: start..start + digits + 1,
                style: Style::ListNumber,
            });
        }
    }
}

/// In a table, `\|` is a pipe inside a cell (code spans too): its backslash
/// is hidden until the caret reaches it.
fn pipe_escapes(text: &str, table: &Range<usize>, marks: &mut Vec<Mark>) {
    let Some(s) = text.get(table.clone()) else {
        return;
    };
    let mut slashes = 0;
    for (i, b) in s.bytes().enumerate() {
        if b == b'|' && slashes % 2 == 1 {
            let at = table.start + i - 1;
            marks.push(Mark {
                range: at..at + 1,
                reveal: Reveal::Token(at..at + 2),
                hide: true,
                glyph: None,
            });
        }
        slashes = if b == b'\\' { slashes + 1 } else { 0 };
    }
}

/// An alert's `[!KIND]` on its first line: the brackets are hidden and the
/// kind is drawn as a label in the alert's colour.
fn alert_label(text: &str, quote: &Range<usize>, kind: Alert, d: &mut Decorations) {
    let Some(s) = text.get(quote.clone()) else {
        return;
    };
    let first = s.split(['\n', '\r']).next().unwrap_or("");
    let Some(open) = first.find("[!") else { return };
    let Some(close) = first
        .get(open..)
        .and_then(|t| t.find(']'))
        .map(|c| open + c)
    else {
        return;
    };
    let at = quote.start;
    push_split(text, d, at + open..at + open + 2, Reveal::Line, true);
    push_split(text, d, at + close..at + close + 1, Reveal::Line, true);
    d.spans.push(Span {
        range: at + open + 2..at + close,
        style: Style::AlertLabel(kind),
    });
}

/// The `>` markers (and one following space) on each line of the block
/// quote at `r`, as many per line as `quotes` (the quotes nested in it,
/// itself included) hold that line, so a literal `>` inside quoted code
/// stays text. Continuation lines may be indented to the quote's own column
/// (it can sit inside a list item). Lazy continuation lines have no markers.
fn quote_marks(text: &str, r: &Range<usize>, quotes: &[Range<usize>], out: &mut Vec<Mark>) {
    let before = text.get(..r.start).unwrap_or("");
    let line0 = before.rfind('\n').map_or(0, |i| i + 1);
    // A quote indented by spaces alone is hidden with its indent, like its
    // continuation lines; one inside a list item starts at its own column.
    let indented = before
        .get(line0..)
        .is_some_and(|p| p.bytes().all(|c| c == b' '));
    let (from, col) = if indented {
        (line0, 0)
    } else {
        (r.start, r.start - line0)
    };
    let Some(s) = text.get(from..r.end) else {
        return;
    };
    let mut line_start = from;
    for (n, line) in s.split_inclusive('\n').enumerate() {
        let b = line.as_bytes();
        let line_end = line_start + line.len();
        let depth = quotes
            .iter()
            .filter(|q| q.start < line_end && q.end > line_start)
            .count();
        // Indentation allowed before the first marker on this line.
        let mut indent = if n == 0 { 3 } else { col + 3 };
        let (mut i, mut end, mut found) = (0, None, 0);
        while found < depth {
            let mut j = i;
            while j < b.len() && j - i < indent && b[j] == b' ' {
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
            found += 1;
            indent = 3;
        }
        if let Some(e) = end {
            out.push(Mark {
                range: line_start..line_start + e,
                reveal: Reveal::Line,
                hide: true,
                glyph: None,
            });
        }
        line_start += line.len();
    }
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;

    #[test]
    fn maths_and_whether_they_have_their_lines_to_themselves() {
        let maths = |t: &str| -> Vec<(String, bool, bool)> {
            let d = decorate(t, 0);
            for m in &d.maths {
                let s = &t[m.range.clone()];
                assert!(s.starts_with('$') && s.ends_with('$'), "{s}");
            }
            let m = d.maths.into_iter();
            m.map(|m| (m.source, m.display, m.block)).collect()
        };
        let one = |t: &str, source: &str, display, block| {
            assert_eq!(maths(t), [(source.to_string(), display, block)], "{t:?}");
        };
        one("a $x^2$ b", "x^2", false, false);
        one("$x$", "x", false, false);
        one("$$x$$", "x", true, true);
        one("$$\nx\n$$\n", "\nx\n", true, true);
        one("$$\r\nx\r\n$$\r\n", "\r\nx\r\n", true, true);
        one("text\n$$\nx\n$$\nmore", "\nx\n", true, true);
        one("text $$x$$", "x", true, false);
        one("$$x$$.", "x", true, false);
        one("text $$\nx\n$$", "\nx\n", true, false);
        one("> $$\n> x\n> $$", "\nx\n", true, true);
        one("> a\n> $$x$$", "x", true, true);
        one("- $$\n  x\n  $$", "\nx\n", true, true);
        one("- a\n\n  $$x$$", "x", true, true);
        one("- [ ] $$x$$", "x", true, false);
        one("# $$x$$", "x", true, false);
        one("| a |\n|---|\n| $\\|x\\|$ |", "|x|", false, false);
        one("| a |\n|---|\n| $$x$$ |", "x", true, false);
        assert!(maths("`$x$` and $5 or $6").is_empty());
        assert!(maths("```\n$$x$$\n```").is_empty());
        let d = decorate("a $x$", 10);
        assert_eq!(d.maths[0].range, 12..15, "in document offsets");
    }

    #[test]
    fn escaped_pipes_in_tables_hide_their_backslash() {
        let t = "| a\\|b | `\\|` |\n|---|---|\n| \\\\ |\n";
        let d = decorate(t, 10);
        let hidden: Vec<_> = d
            .marks
            .iter()
            .filter(|m| m.hide && m.range.len() == 1)
            .map(|m| (m.range.start - 10, m.reveal.clone()))
            .collect();
        // The backticks (9, 12) are hidden as code delimiters.
        let token = |a: usize| Reveal::Token(a + 10..a + 12);
        assert_eq!(
            hidden,
            [
                (3, token(3)),
                (9, Reveal::Token(19..23)),
                (10, token(10)),
                (12, Reveal::Token(19..23))
            ]
        );
        // Outside a table, `\|` is left alone.
        assert!(decorate("a\\|b\n", 0).marks.is_empty());
    }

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
        assert!(hidden("$x^2$").is_empty(), "math is drawn whole, or not");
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
            [(Style::Link, "[**b**](u)"), (Style::Strong, "**b**")]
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
    fn quote_markers_are_hidden_line_prefixes() {
        let t = "> a\n> > b\nlazy\n";
        let d = decorate(t, 0);
        let m: Vec<_> = d.marks.iter().map(|m| &t[m.range.clone()]).collect();
        assert_eq!(m, ["> ", "> > "]);
        assert!(d.marks.iter().all(|m| m.hide && m.reveal == Reveal::Line));
        let quotes = d.spans.iter().filter(|s| s.style == Style::Quote(None));
        assert_eq!(quotes.count(), 2);
    }

    #[test]
    fn code_fences_hide_until_the_caret_is_in_the_block() {
        let t = "```rust\nlet x = 1;\n```\n";
        let d = decorate(t, 0);
        let m: Vec<_> = d.marks.iter().map(|m| &t[m.range.clone()]).collect();
        assert_eq!(m, ["```rust", "```"]);
        let block = Reveal::Block(0..t.len() - 1);
        assert!(d.marks.iter().all(|m| m.hide && m.reveal == block));
        assert_eq!(d.spans[0].style, Style::CodeBlock);
        // Delimiters inside code are text, not syntax.
        assert!(decorate("```\n**x**\n```\n", 0)
            .spans
            .iter()
            .all(|s| s.style == Style::CodeBlock));
    }

    /// The one fenced block in `t`, decorated at `base`, as text: (open
    /// fence, close fence, lang, code).
    fn fence(t: &str) -> (String, Option<String>, Option<String>, String) {
        let base = 7;
        let d = decorate(t, base);
        assert_eq!(d.fences.len(), 1, "{t:?}: {d:?}");
        let f = &d.fences[0];
        let doc = format!("{}{t}", " ".repeat(base));
        let at = |r: &Range<usize>| doc[r.clone()].to_string();
        (
            at(&f.open),
            f.close.as_ref().map(at),
            f.lang.clone(),
            f.code_in(&doc),
        )
    }

    fn s(x: &str) -> Option<String> {
        Some(x.to_string())
    }

    #[test]
    fn fenced_code_finds_its_fences_badge_and_code() {
        let cases = [
            // Attributes stay in the badge as written: its first word.
            (
                "```rust,ignore\nfn a() {}\n```\n",
                "```rust,ignore",
                s("```"),
                s("rust,ignore"),
                "fn a() {}\n",
            ),
            (
                "``` {.python} x\nprint()\n```\n",
                "``` {.python} x",
                s("```"),
                s("{.python}"),
                "print()\n",
            ),
            // Tilde fences, and longer fences closed by a longer one.
            ("~~~ sh\nls\n~~~\n", "~~~ sh", s("~~~"), s("sh"), "ls\n"),
            (
                "````md\n```\nx\n```\n`````\n",
                "````md",
                s("`````"),
                s("md"),
                "```\nx\n```\n",
            ),
            // CRLF line endings are kept in the copied code.
            (
                "```js\r\na;\r\nb;\r\n```\r\n",
                "```js",
                s("```"),
                s("js"),
                "a;\r\nb;\r\n",
            ),
            // No info string: no badge.
            ("```\nx\n```", "```", s("```"), None, "x\n"),
            // Unclosed: no closing fence.
            ("```py\nx = 1\n", "```py", None, s("py"), "x = 1\n"),
            (
                "```py\nx = 1\n```not a fence\n",
                "```py",
                None,
                s("py"),
                "x = 1\n```not a fence\n",
            ),
            // Empty, closed and unclosed.
            ("```rust\n```\n", "```rust", s("```"), s("rust"), ""),
            ("```rust\n", "```rust", None, s("rust"), ""),
            // In a list item or a quote: the code without their prefixes.
            (
                "- ```c\n  int a;\n    b;\n  ```\n",
                "```c",
                s("```"),
                s("c"),
                "int a;\n  b;\n",
            ),
            (
                "> ```c\n> int a;\n> ```\n",
                "```c",
                s("```"),
                s("c"),
                "int a;\n",
            ),
        ];
        for (t, open, close, lang, code) in cases {
            assert_eq!(
                fence(t),
                (open.to_string(), close, lang, code.to_string()),
                "{t:?}"
            );
        }
    }

    #[test]
    fn a_fenced_block_holds_the_caret_on_either_fence() {
        let t = "a\n\n```rust\nx\n```\n\nb\n";
        let d = decorate(&t[3..], 3);
        let f = &d.fences[0];
        assert_eq!(&t[f.range.clone()], "```rust\nx\n```");
        let none = usize::MAX..usize::MAX;
        // Each end of each fence, and the code between.
        for caret in [3, 10, 11, 13, 16] {
            assert!(f.holds(caret, &none), "{caret}");
        }
        // The blank lines around it are outside.
        assert!(!f.holds(2, &none));
        assert!(!f.holds(17, &none));
        // A selection reaching into it reveals it; one ending at its start
        // does not.
        assert!(f.holds(0, &(0..4)));
        assert!(!f.holds(0, &(0..3)));
    }

    #[test]
    fn a_tab_s_columns_past_the_container_s_indent_are_copied() {
        // Neon: a tab whose first columns are the indent of the list item,
        // quote or fence comes from pulldown-cmark as spaces that are not
        // in the text; they are the code's own indent.
        for (t, code) in [
            ("- ```\n\tx\n  ```\n", "  x\n"),
            ("  ```\n\tx\n  ```\n", "  x\n"),
            ("> ```\n>\tx\n> ```\n", "  x\n"),
            ("- ```\n\t\tx\n  ```\n", "  \tx\n"),
        ] {
            assert_eq!(fence(t).3, code, "{t:?}");
        }
    }

    /// The text of the one fenced block's range in `t`.
    fn fence_range(t: &str) -> &str {
        let d = decorate(t, 0);
        assert_eq!(d.fences.len(), 1, "{t:?}");
        &t[d.fences[0].range.clone()]
    }

    #[test]
    fn an_unclosed_top_level_block_runs_to_the_end_of_the_document() {
        // Neon: the caret on the empty last line after Enter is in it, so
        // its fence does not flicker hidden as each line is begun.
        let t = "```py\nx\n";
        assert_eq!(fence_range(t), t);
        assert!(decorate(t, 0).fences[0].holds(t.len(), &(0..0)));
        assert_eq!(fence_range("```py\n"), "```py\n");
        // A closed one stops at its closing fence.
        assert_eq!(fence_range("```py\nx\n```\n"), "```py\nx\n```");
    }

    #[test]
    fn an_unclosed_nested_block_stays_in_its_container() {
        // Neon: a blank last line of code ends the block on that line, not
        // past its line break, outside the quote or on the next item.
        assert_eq!(fence_range("> ```\n> x\n>\n\nout\n"), "> ```\n> x\n>");
        assert_eq!(fence_range("- ```\n  x\n\n- b\n"), "- ```\n  x");
    }

    #[test]
    fn a_fenced_block_starts_at_its_opening_line() {
        // Neon: a caret before the backticks, on the indent or the list or
        // quote markers, is in the block; the fence itself is unchanged.
        for (t, open) in [
            ("- ```c\n  x\n  ```\n", "```c"),
            ("> ```c\n> x\n> ```\n", "```c"),
            ("  ```c\nx\n  ```\n", "```c"),
        ] {
            let d = decorate(t, 0);
            let f = &d.fences[0];
            assert_eq!(f.range.start, 0, "{t:?}");
            assert_eq!(&t[f.open.clone()], open);
            assert!(f.holds(0, &(0..0)));
        }
    }

    #[test]
    fn fences_in_a_list_or_quote_hide_only_the_fence() {
        let t = "- ```c\n  x\n  ```\n";
        let d = decorate(t, 0);
        let fences: Vec<_> = d
            .marks
            .iter()
            .filter(|m| matches!(m.reveal, Reveal::Block(_)))
            .map(|m| &t[m.range.clone()])
            .collect();
        assert_eq!(fences, ["```c", "```"]);
        // The bullet is still a glyph.
        assert!(d.marks.iter().any(|m| m.glyph == Some(Glyph::Bullet)));
    }

    #[test]
    fn indented_code_is_code_not_markdown() {
        for t in [
            "    # comment\n    x = **2**\n",
            "\t`code`\n",
            "    ~~~ not a fence\n",
        ] {
            let d = decorate(t, 0);
            assert!(
                d.spans.iter().all(|s| s.style == Style::CodeBlock),
                "{t:?}: {d:?}"
            );
            assert_eq!(d.spans.len(), 1, "{t:?}");
            assert!(d.marks.is_empty(), "{t:?}: {d:?}");
        }
    }

    #[test]
    fn setext_style_stops_before_the_underline() {
        let t = "Title\n=====\n";
        let d = decorate(t, 0);
        assert_eq!(d.spans[0].style, Style::Heading(1));
        assert_eq!(&t[d.spans[0].range.clone()], "Title");
    }

    #[test]
    fn nested_headings_are_bold_not_sized() {
        for t in ["> # Quoted\n", "- # Listed\n"] {
            let d = decorate(t, 0);
            assert!(
                !d.spans.iter().any(|s| matches!(s.style, Style::Heading(_))),
                "{t:?}"
            );
            assert!(d.spans.iter().any(|s| s.style == Style::Strong), "{t:?}");
        }
    }

    #[test]
    fn empty_fenced_block_hides_its_fences() {
        let t = "```rust\n```\n";
        let d = decorate(t, 0);
        let m: Vec<_> = d.marks.iter().map(|m| &t[m.range.clone()]).collect();
        assert_eq!(m, ["```rust", "```"]);
    }

    #[test]
    fn indented_code_has_no_fences() {
        assert!(decorate("    x\n", 0).fences.is_empty());
    }

    #[test]
    fn quote_markers_respect_depth_and_list_indent() {
        let t = "> ```\n> > literal\n> ```\n";
        let d = decorate(t, 0);
        let m: Vec<_> = d
            .marks
            .iter()
            .filter(|m| !m.hide)
            .map(|m| &t[m.range.clone()])
            .collect();
        assert!(!m.contains(&"> > "), "{m:?}");
        // The literal `>` is code: no quote marker covers it.
        assert!(d.marks.iter().all(|m| !t[m.range.clone()].contains("> >")));
        let t = "- a\n  - > q1\n    > q2\n";
        let d = decorate(t, 0);
        let m: Vec<_> = d
            .marks
            .iter()
            .filter(|m| m.glyph.is_none())
            .map(|m| &t[m.range.clone()])
            .collect();
        assert_eq!(m, ["> ", "    > "]);
    }

    #[test]
    fn line_breaks_in_table_cells_are_glyphs() {
        let t = "| a<br>b | <BR/> **c<br />d** |\n|---|---|\n| `<br>` | <b>x |\n\np<br>q\n";
        assert_eq!(
            glyphs(t),
            [
                ("<br>", Glyph::Break),
                ("<BR/>", Glyph::Break),
                ("<br />", Glyph::Break)
            ]
        );
        // Each shows as written while the caret is in its cell.
        let d = decorate(t, 0);
        let m = &d.marks.iter().find(|m| m.glyph.is_some()).unwrap();
        let Reveal::Block(cell) = &m.reveal else {
            panic!("{m:?}")
        };
        assert_eq!(t[cell.clone()].trim(), "a<br>b");
    }

    fn glyphs(t: &str) -> Vec<(&str, Glyph)> {
        decorate(t, 0)
            .marks
            .iter()
            .filter_map(|m| Some((&t[m.range.clone()], m.glyph?)))
            .collect()
    }

    #[test]
    fn bullets_become_glyphs_and_numbers_stay() {
        let t = "- a\n* b\n  + c\n-\n\n1. one\n2) two\n";
        assert_eq!(
            glyphs(t),
            [
                ("-", Glyph::Bullet),
                ("*", Glyph::Bullet),
                ("+", Glyph::Bullet),
                ("-", Glyph::Bullet)
            ]
        );
        let d = decorate(t, 0);
        assert!(d.marks.iter().all(|m| m.reveal == Reveal::Line));
        // Nothing in the numbered list is marked.
        assert!(d.marks.iter().all(|m| m.range.end <= t.find("1.").unwrap()));
        // A bullet inside a quote, and a list inside a numbered item.
        assert_eq!(glyphs("> - q\n"), [("-", Glyph::Bullet)]);
        assert_eq!(glyphs("1. x\n   - y\n"), [("-", Glyph::Bullet)]);
    }

    #[test]
    fn task_items_hide_the_marker_and_draw_a_checkbox() {
        let t = "- [ ] todo\n- [x] done\n1. [X] num\n";
        assert_eq!(
            glyphs(t),
            [
                ("[ ]", Glyph::Checkbox { checked: false }),
                ("[x]", Glyph::Checkbox { checked: true }),
                ("[X]", Glyph::Checkbox { checked: true })
            ]
        );
        assert_eq!(hidden(t), ["- ", "- ", "1. "]);
        // In a loose list the checkbox sits inside a paragraph.
        let t = "- [ ] a\n\n- [x] b\n";
        assert_eq!(hidden(t), ["- ", "- "]);
        assert_eq!(glyphs(t).len(), 2);
        // Not a task: brackets without a space after, or in a paragraph.
        assert!(glyphs("[ ] no\n").is_empty());
        assert_eq!(glyphs("- [ ]x\n"), [("-", Glyph::Bullet)]);
    }

    #[test]
    fn indented_items_keep_their_indent() {
        // Neon: an item's range starts before its indent.
        assert_eq!(glyphs("  - a\n"), [("-", Glyph::Bullet)]);
        let t = "- p\n    - c\n";
        assert_eq!(glyphs(t), [("-", Glyph::Bullet), ("-", Glyph::Bullet)]);
        let t = "  - [ ] a\n- [ ] p\n    - [x] c\n";
        assert_eq!(hidden(t), ["- ", "- ", "- "]);
        // Spaces or a tab before the checkbox: the box is `[ ]` alone.
        let t = "-   \t[ ] a\n- [\t] b\n";
        assert_eq!(
            glyphs(t),
            [
                ("[ ]", Glyph::Checkbox { checked: false }),
                ("[\t]", Glyph::Checkbox { checked: false })
            ]
        );
    }

    #[test]
    fn quote_markers_follow_each_lines_depth() {
        // Neon: a `>` in quoted code after a nested quote stays text.
        let t = "> > nested\n>\n> ```\n> > literal\n> ```\n";
        // (The fences are hidden too, away from the caret.)
        assert_eq!(hidden(t), ["> > ", ">", "> ", "```", "> ", "> ", "```"]);
        // An indented quote hides its indent on every line.
        assert_eq!(hidden("  > a\n  > b\n"), ["  > ", "  > "]);
        // Inside a list item the indent before `>` belongs to the item.
        let t = "- > a\n  > b\n";
        let m: Vec<_> = decorate(t, 0)
            .marks
            .iter()
            .filter(|m| m.glyph.is_none())
            .map(|m| &t[m.range.clone()])
            .collect();
        assert_eq!(m, ["> ", "  > "]);
    }

    #[test]
    fn alerts_have_a_kind_and_a_label() {
        let t = "> [!WARNING]\n> Careful.\n";
        let d = decorate(t, 0);
        assert!(d
            .spans
            .iter()
            .any(|s| s.style == Style::Quote(Some(Alert::Warning)) && s.range == (0..t.len() - 1)));
        assert!(styles(t).contains(&(Style::AlertLabel(Alert::Warning), "WARNING")));
        assert_eq!(hidden(t), ["> ", "[!", "]", "> "]);
        let t = "> [!tip]\r\n> x\r\n";
        assert!(styles(t).contains(&(Style::AlertLabel(Alert::Tip), "tip")));
        // An unknown kind is a plain quote whose text stays.
        let t = "> [!NOPE]\n> x\n";
        assert!(styles(t).iter().any(|s| s.0 == Style::Quote(None)));
        assert_eq!(hidden(t), ["> ", "> "]);
    }

    #[test]
    fn rules_are_hidden_and_styled() {
        for t in ["---\n", "***\r\n", " - - -\n", "___"] {
            let d = decorate(t, 0);
            assert_eq!(d.spans.len(), 1, "{t:?}");
            assert_eq!(d.spans[0].style, Style::Rule);
            assert_eq!(&t[d.spans[0].range.clone()], t.trim());
            assert_eq!(hidden(t), [t.trim()]);
        }
        // A setext underline is a heading, not a rule.
        assert!(styles("T\n---\n").iter().all(|s| s.0 != Style::Rule));
    }

    #[test]
    fn front_matter_is_a_dimmed_code_block_with_a_badge() {
        let t = "---\ntitle: x\n---\n# Hi\n";
        let d = decorate(t, 0);
        let [f] = &d.fences[..] else {
            panic!("{:?}", d.fences)
        };
        assert!(f.front_matter);
        assert_eq!(f.lang.as_deref(), Some("YAML"));
        assert_eq!(&t[f.range.clone()], "---\ntitle: x\n---");
        assert_eq!(f.code_in(t), "title: x\n");
        // Both fences show, dimmed, wherever the caret is: only the
        // heading's `# ` hides.
        assert_eq!(hidden(t), ["# "]);
        let fences: Vec<_> = d
            .marks
            .iter()
            .filter(|m| !m.hide)
            .map(|m| &t[m.range.clone()])
            .collect();
        assert_eq!(fences, ["---", "---"]);
        // No rule, no setext heading: a code block, then the real heading.
        let st = styles(t);
        assert!(
            st.iter()
                .all(|s| s.0 != Style::Rule && s.0 != Style::Heading(2)),
            "{st:?}"
        );
        assert!(
            st.contains(&(Style::CodeBlock, "---\ntitle: x\n---")),
            "{st:?}"
        );
        assert!(st.contains(&(Style::Heading(1), "# Hi")), "{st:?}");
        // A bare `\r` after the opening fence: no mark spans it.
        let t = "---\r   \na: 1\n---\n";
        let d = decorate(t, 0);
        assert_eq!(d.fences.len(), 1);
        for m in &d.marks {
            assert!(!t[m.range.clone()].contains(['\r', '\n']), "{m:?}");
        }
        // TOML, with CRLF line ends.
        let t = "+++\r\na = 1\r\n+++\r\n";
        let f = &decorate(t, 0).fences[0];
        assert_eq!(f.lang.as_deref(), Some("TOML"));
        assert_eq!(f.code_in(t), "a = 1\r\n");
        // Not at the Document's start: a rule and a heading, as before.
        let t = "---\ntitle: x\n---\n";
        assert!(decorate(t, 10).fences.is_empty());
        assert!(styles("\n---\ntitle: x\n---\n")
            .iter()
            .any(|s| s.0 == Style::Rule));
    }

    #[test]
    fn links_carry_their_destination() {
        let d = decorate(
            "a [x](http://e.com) <https://f.org> [r](doc.md#h) <a@b.md>",
            3,
        );
        let l: Vec<_> = d
            .links
            .iter()
            .map(|l| (l.range.clone(), l.dest.as_str()))
            .collect();
        assert_eq!(
            l,
            [
                (5..22, "http://e.com"),
                (23..38, "https://f.org"),
                (39..52, "doc.md#h")
            ]
        );
    }

    #[test]
    fn images_alone_on_a_line_are_blocks() {
        let t = "![a *b*](p.png)\n\n  [![l](q.svg)](https://e.com)  \n\ntext ![c](r.gif) and [x ![d](s.png)](u)\n\n![e](t.png)\nmore\n";
        let d = decorate(t, 0);
        let i: Vec<_> = d
            .images
            .iter()
            .map(|i| (i.dest.as_str(), i.alt.as_str(), i.block, i.link.as_deref()))
            .collect();
        assert_eq!(
            i,
            [
                ("p.png", "a b", true, None),
                ("q.svg", "l", true, Some("https://e.com")),
                ("r.gif", "c", false, None),
                ("s.png", "d", false, None),
                // Alone on its line, but not the whole paragraph.
                ("t.png", "e", false, None),
            ]
        );
        // In a list or a quote, an image is inline.
        for t in ["- ![a](p.png)\n", "> ![a](p.png)\n", "# ![a](p.png)\n"] {
            assert!(!decorate(t, 0).images[0].block, "{t:?}");
        }
        // A block image hides its line, the link around it included.
        let line = |m: &Mark| m.reveal == Reveal::Line && m.hide;
        let hidden: Vec<_> = d
            .marks
            .iter()
            .filter(|m| line(m))
            .map(|m| &t[m.range.clone()])
            .collect();
        assert_eq!(hidden, ["![a *b*](p.png)", "[![l](q.svg)](https://e.com)"]);
        // An inline one: a glyph, its alt in a chip, the rest hidden.
        let c = t.find("![c]").unwrap();
        let g = d.marks.iter().find(|m| m.range.start == c).unwrap();
        assert_eq!((g.range.len(), g.glyph), (2, Some(Glyph::Image)));
        assert!(d
            .spans
            .iter()
            .any(|s| s.style == Style::ImageAlt && &t[s.range.clone()] == "c"));
        assert!(d
            .marks
            .iter()
            .any(|m| m.hide && &t[m.range.clone()] == "](r.gif)"));
        // An empty alt still has its glyph.
        let d = decorate("x ![](e.png)", 0);
        assert_eq!(d.marks.len(), 2);
        assert_eq!(d.marks[1].range, 4..12);
    }

    #[test]
    fn marks_never_split_chars() {
        for t in [
            "**é**",
            "`é`",
            "# é",
            "> é",
            "[é](é)",
            "~~é~~",
            "$é$",
            "- é",
            "- [ ] é",
            "> [!NOTE]é",
        ] {
            for m in decorate(t, 0).marks {
                assert!(t.is_char_boundary(m.range.start) && t.is_char_boundary(m.range.end));
            }
        }
    }

    use proptest::prelude::*;

    fn piece() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![
            "# ",
            "## ",
            "text",
            " ",
            "é",
            "😀",
            "\n",
            "\r\n",
            "\n\n",
            "- ",
            "> ",
            "1. ",
            "**",
            "*",
            "_",
            "__",
            "~~",
            "`",
            "``",
            "```\n",
            "~~~\n",
            "[",
            "]",
            "(",
            ")",
            "<",
            ">",
            "$",
            "$$",
            "\\",
            "===\n",
            "---\n",
            "    ",
            "|",
            "!",
            "http://x",
            "[ ] ",
            "[x] ",
            "* ",
            "+ ",
            "> [!NOTE]\n",
            "[!TIP]",
            "***\n",
            "[^1]",
            "[^n]: ",
            "![^1]",
        ])
    }

    /// Issue #136: a line right under a list item is part of it.
    #[test]
    fn lazy_lines() {
        let lazy = |t: &str| -> Vec<(String, String)> {
            let lines = decorate(t, 0).lazy;
            let line = |s: usize| t[s..].lines().next().unwrap().to_string();
            lines.into_iter().map(|l| (line(l.start), l.lead)).collect()
        };
        let one = |t: &str, line: &str, lead: &str| {
            assert_eq!(lazy(t), [(line.to_string(), lead.to_string())], "{t:?}");
        };
        one("- one\n- two\n  - nested\nplain\n", "plain", "  - ");
        one("- one\r\nplain\r\n", "plain", "- ");
        one("12. one\nplain", "plain", "12. ");
        one("- [ ] one\nplain", "plain", "[ ] ");
        one("  1. [x] one\nplain", "plain", "  [ ] ");
        one("- one  \nplain", "plain", "- ");
        one("- *one\nplain* x", "plain* x", "- ");
        // Its own spaces count.
        one("- one\n plain", " plain", "-");
        one("- a\n  - b\n  plain", "  plain", "- ");
        // In quotes, and out of them.
        one("> - one\n> plain", "> plain", "- ");
        one("> - one\nplain", "plain", "- ");
        one("- > one\nplain", "plain", "- ");
        // Spaces under a checkbox, and items that start on one line.
        one("1. [ ] one\n  plain", "  plain", "[ ]");
        one("100. [ ] one\n   plain", "   plain", "[ ]");
        one("1. - [ ] task\nplain", "plain", "1. [ ] ");
        one("- - [x] task\nplain", "plain", "- [ ] ");
        // Breaks inside code and math.
        one("- `one\ntwo`", "two`", "- ");
        one("- $a +\nb$", "b$", "- ");
        // Indented as the item is, after a blank line, or no list.
        for t in [
            "- one\n  more\n",
            "- one\n\nplain\n",
            "a\nb\n",
            "> a\nb\n",
            "- a\n\tb\n",
            // In a quote of its own line, which has no indent as drawn.
            "- first\n\n  > quote\nlazy\n",
            "[^1]: - one\nplain\n",
        ] {
            assert_eq!(lazy(t), [], "{t:?}");
        }
    }

    /// Issue #139: a reference is one only if its footnote is defined, be
    /// that in another block.
    /// Found by the property test on CI: the labels of footnotes defined
    /// elsewhere made a last line without a line break read as a task.
    #[test]
    fn labels_not_used_change_nothing() {
        for t in ["* [ ]", "- [x]", "1. [ ]", "a [^1]\n\n* [ ]"] {
            assert_eq!(
                decorate(t, 0),
                decorate_with(t, 0, &["zz"], &LinkDefs::default()),
                "{t:?}"
            );
        }
        // One used still counts, in any case.
        let used = decorate_with("a [^N]", 0, &["n"], &LinkDefs::default());
        assert_eq!(used.notes.len(), 1);
    }

    #[test]
    fn footnotes() {
        let t = "a[^1] b[^note] `[^1]` [^2]\n";
        assert!(decorate(t, 0).notes.is_empty());
        assert_eq!(note_labels(t).collect::<Vec<_>>(), ["1", "note", "1", "2"]);
        let d = decorate_with(t, 10, &["1", "NOTE"], &LinkDefs::default());
        let notes: Vec<_> = d
            .notes
            .iter()
            .map(|n| &t[n.range.start - 10..n.range.end - 10])
            .collect();
        assert_eq!(notes, ["[^1]", "[^note]"]);
        // An escaped bracket is part of the label.
        assert_eq!(note_labels("[^a\\]:b]").collect::<Vec<_>>(), ["a\\]:b"]);
        let escaped = decorate("[^a\\]:b]: text\n", 0).notes;
        assert_eq!(escaped[0].range, 0..9);
        // Front Matter alone, and nothing after it.
        let front = decorate_with("---\na: \"[^1]\"\n---\n", 0, &["1"], &LinkDefs::default());
        assert!(front.notes.is_empty() && front.spans.len() == 1);
        let marks: Vec<_> = d
            .marks
            .iter()
            .filter(|m| !matches!(&m.reveal, Reveal::Token(r) if r.start > 30))
            .map(|m| (&t[m.range.start - 10..m.range.end - 10], m.glyph))
            .collect();
        let want = [
            ("[^", None),
            ("1", Some(Glyph::Raised(1))),
            ("]", None),
            ("^", None),
            ("`", None),
            ("`", None),
        ];
        assert_eq!(marks, want);
        // The definition itself, and a reference in one.
        let t = "[^12]: See[^12] it.\n\n    More.\n";
        let d = decorate(t, 0);
        let notes: Vec<_> = d
            .notes
            .iter()
            .map(|n| (&t[n.range.clone()], n.definition))
            .collect();
        assert_eq!(notes, [("[^12]:", true), ("[^12]", false)]);
        assert!(d
            .marks
            .iter()
            .any(|m| m.reveal == Reveal::Line && &t[m.range.clone()] == "]:"));
        // In a quote, and escaped.
        let d = decorate_with("> x[^1] \\[^1]\n", 0, &["1"], &LinkDefs::default());
        assert_eq!(d.notes.len(), 1);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(3000)
        ))]
        #[test]
        fn decorations_stay_in_the_text(parts in prop::collection::vec(piece(), 0..30), base in 0usize..5) {
            let t: String = parts.concat();
            // A label that is not in the text changes nothing.
            prop_assert_eq!(&decorate(&t, base), &decorate_with(&t, base, &["zz"], &LinkDefs::default()), "{:?}", &t);
            let d = decorate_with(&t, base, &["1", "n"], &LinkDefs::default());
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
                // A glyph replaces a non-empty prefix.
                prop_assert!(m.glyph.is_none() || !m.range.is_empty());
            }
            for n in &d.notes {
                prop_assert!(ok(&n.range), "note {:?} in {:?}", n, t);
            }
            for l in &d.lazy {
                prop_assert!(ok(&(l.start..l.start)), "lazy {:?} in {:?}", l, t);
                prop_assert!(t[..l.start - base].ends_with(['\n', '\r']));
            }
            for l in &d.links {
                prop_assert!(ok(&l.range), "link {:?} in {:?}", l, t);
            }
            // A fenced block's fences and code lie inside it, in order;
            // its fences never span a line break.
            for f in &d.fences {
                prop_assert!(ok(&f.range), "fence {:?} in {:?}", f, t);
                let inside = |r: &Range<usize>| ok(r) && f.range.start <= r.start && r.end <= f.range.end;
                prop_assert!(inside(&f.open));
                prop_assert!(f.close.as_ref().is_none_or(|c| inside(c) && c.start >= f.open.end));
                // The block starts at its opening line's start.
                prop_assert!(f.range.start == base || t[..f.range.start - base].ends_with(['\n', '\r']));
                // The last line of code may end in a line break past the block.
                let code: Vec<_> = f.code.iter().filter_map(CodePiece::slice).collect();
                let code_end = code.last().map_or(0, |c| trim_end_newlines(&t, c.start - base..c.end - base).end);
                prop_assert!(code.iter().all(|c| ok(c) && c.start >= f.open.end));
                prop_assert!(code.is_empty() || code_end + base <= f.range.end, "{:?} in {:?}", f, t);
                let mut fences = std::iter::once(&f.open).chain(&f.close);
                prop_assert!(fences.all(|r| !t[r.start - base..r.end - base].contains(['\n', '\r'])));
                prop_assert!(code.windows(2).all(|w| w[0].end <= w[1].start));
            }
        }
    }
}
