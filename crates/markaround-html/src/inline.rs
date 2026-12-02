//! Inline content: runs of text with their emphasis, code spans, links,
//! images and line breaks, gathered from the HTML with its whitespace
//! collapsed as a browser shows it, then written as Markdown.
//!
//! Text is escaped as it is gathered, so the Markdown shows the same
//! characters the HTML did: `\`, `` ` ``, `*`, `[`, `]`, `<`, `~` and `$`
//! (math is in the Dialect) always, `_` where it could start or end
//! emphasis, and `&` where it would read as an entity. Characters that
//! mean something only at the start of a line (`#`, `>`, `-`, `+`, `=`,
//! `1.`) are escaped by `escape_line_start` once lines are known.

/// The emphasis a run of text has. `code`: shown in a monospace font, so
/// written as a code span.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
}

impl Style {
    fn has(self, m: Mark) -> bool {
        match m {
            Mark::Bold => self.bold,
            Mark::Italic => self.italic,
            Mark::Strike => self.strike,
        }
    }

    /// The emphasis both have (`code` is not emphasis).
    fn common(self, other: Self) -> Self {
        Self {
            bold: self.bold && other.bold,
            italic: self.italic && other.italic,
            strike: self.strike && other.strike,
            code: false,
        }
    }
}

/// An emphasis delimiter, in the order they open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Bold,
    Italic,
    Strike,
}

impl Mark {
    const ALL: [Mark; 3] = [Mark::Bold, Mark::Italic, Mark::Strike];

    fn delim(self) -> &'static str {
        match self {
            Mark::Bold => "**",
            Mark::Italic => "*",
            Mark::Strike => "~~",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Inline {
    /// Markdown text, already escaped. Never starts with a space; a space
    /// between runs ends the earlier one.
    Text(String, Style),
    /// A code span's content, as it is (whitespace collapsed).
    Code(String, Style),
    Link {
        href: String,
        title: String,
        content: Vec<Inline>,
    },
    Image {
        src: String,
        alt: String,
        title: String,
    },
    Break,
    /// Raw inline HTML the Dialect renders: `<sup>`, `</sub>`.
    Tag(&'static str),
}

/// Inline content as it is gathered. `space`: whitespace was seen and is
/// written (as one space) only if more content follows on the line.
#[derive(Debug, Default)]
pub(crate) struct Inlines {
    pub items: Vec<Inline>,
    space: bool,
    /// Whitespace came before any content.
    lead: bool,
    /// A checkbox came first: a task list item's (checked or not).
    pub checkbox: Option<bool>,
}

/// HTML's collapsible whitespace, and the no-break space, which pasted
/// text uses for plain spacing (Markdown would collapse it anyway).
pub(crate) fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C' | '\u{a0}')
}

impl Inlines {
    pub fn is_empty(&self) -> bool {
        self.items.iter().all(|i| matches!(i, Inline::Break))
    }

    fn at_line_start(&self) -> bool {
        matches!(self.items.last(), None | Some(Inline::Break))
    }

    /// Write a pending space, if content went before it on the line: onto
    /// the end of the last run when it is text, so the run that follows
    /// starts without one.
    fn flush_space(&mut self) {
        if std::mem::take(&mut self.space) && !self.at_line_start() {
            match self.items.last_mut() {
                Some(Inline::Text(t, _)) => t.push(' '),
                _ => self.items.push(Inline::Text(" ".into(), Style::default())),
            }
        }
    }

    /// Text from the HTML, in `style`.
    pub fn text(&mut self, raw: &str, style: Style) {
        if style.code {
            return self.code(raw, style);
        }
        let chars: Vec<char> = raw.chars().collect();
        let mut out = String::new();
        for (i, &c) in chars.iter().enumerate() {
            if is_ws(c) {
                if !out.is_empty() {
                    self.push_text(std::mem::take(&mut out), style);
                }
                self.note_space();
                continue;
            }
            let prev = i.checked_sub(1).and_then(|p| chars.get(p)).copied();
            let next = chars.get(i + 1).copied();
            escape_char(c, prev, next, &chars[i + 1..], &mut out);
        }
        if !out.is_empty() {
            self.push_text(out, style);
        }
    }

    fn push_text(&mut self, s: String, style: Style) {
        self.flush_space();
        match self.items.last_mut() {
            Some(Inline::Text(t, st)) if *st == style => t.push_str(&s),
            _ => self.items.push(Inline::Text(s, style)),
        }
    }

    /// Code span text: whitespace collapsed, nothing escaped. Code next to
    /// code in the same style is one span.
    fn code(&mut self, raw: &str, style: Style) {
        for (n, w) in raw.split(is_ws).enumerate() {
            if n > 0 {
                self.note_space();
            }
            if w.is_empty() {
                continue;
            }
            // A space between two parts of one span stays inside it.
            if let Some(Inline::Code(t, st)) = self.items.last_mut() {
                if *st == style {
                    if std::mem::take(&mut self.space) {
                        t.push(' ');
                    }
                    t.push_str(w);
                    continue;
                }
            }
            self.flush_space();
            self.items.push(Inline::Code(w.to_string(), style));
        }
    }

    /// Whitespace seen; before any content it is remembered as `lead`, so
    /// a link's leading space can go before the link.
    fn note_space(&mut self) {
        self.space = true;
        if self.items.is_empty() {
            self.lead = true;
        }
    }

    /// A hard line break. Whitespace before or after it is dropped.
    pub fn line_break(&mut self) {
        self.space = false;
        self.trim_end();
        self.items.push(Inline::Break);
    }

    /// Where one block ends and another starts in content that must stay
    /// inline (a table cell, a heading): a line break between content.
    pub fn boundary(&mut self) {
        if self.at_line_start() {
            self.space = false;
        } else {
            self.line_break();
        }
    }

    pub fn image(&mut self, src: String, alt: String, title: String) {
        self.flush_space();
        self.items.push(Inline::Image { src, alt, title });
    }

    pub fn link(&mut self, href: String, title: String, mut content: Inlines) {
        content.trim_end();
        self.space |= content.lead;
        if content.is_empty() {
            self.space |= content.space;
            return;
        }
        self.flush_space();
        self.items.push(Inline::Link {
            href,
            title,
            content: content.items,
        });
        self.space = content.space;
    }

    /// `<sup>` and the like; an element with no content leaves nothing.
    pub fn tag(&mut self, open: &'static str, close: &'static str, content: Inlines) {
        let mut content = content;
        content.trim_end();
        self.space |= content.lead;
        if content.is_empty() {
            self.space |= content.space;
            return;
        }
        self.flush_space();
        self.items.push(Inline::Tag(open));
        self.items.extend(content.items);
        self.items.push(Inline::Tag(close));
        self.space = content.space;
    }

    pub fn checkbox(&mut self, checked: bool) {
        if self.items.is_empty() && self.checkbox.is_none() {
            self.checkbox = Some(checked);
        }
    }

    /// Drop trailing spaces and line breaks.
    pub fn trim_end(&mut self) {
        loop {
            match self.items.last_mut() {
                Some(Inline::Break) => {
                    self.items.pop();
                }
                Some(Inline::Text(t, _)) if t.ends_with(' ') => {
                    let n = t.trim_end_matches(' ').len();
                    t.truncate(n);
                    if t.is_empty() {
                        self.items.pop();
                    }
                }
                _ => break,
            }
        }
    }

    /// The content, ready to write: no line breaks before or after it.
    pub fn finish(mut self) -> Vec<Inline> {
        self.trim_end();
        let lead = self
            .items
            .iter()
            .take_while(|i| matches!(i, Inline::Break))
            .count();
        self.items.drain(..lead);
        self.items
    }
}

/// Escape `c` (from text, with the characters around it) into `out`.
fn escape_char(c: char, prev: Option<char>, next: Option<char>, rest: &[char], out: &mut String) {
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let esc = match c {
        '\\' | '`' | '*' | '[' | ']' | '<' | '~' | '$' => true,
        // Inside a word `_` cannot open or close emphasis.
        '_' => !(word(prev) && word(next)),
        '&' => looks_like_entity(rest),
        _ => false,
    };
    if esc {
        out.push('\\');
    }
    out.push(c);
}

/// `rest` (what follows a `&`) would make it an entity reference: `#123;`,
/// `#x1F;` or `name;`.
fn looks_like_entity(rest: &[char]) -> bool {
    let body: Vec<char> = rest.iter().take(34).copied().collect();
    let Some(end) = body.iter().position(|&c| c == ';') else {
        return false;
    };
    let name = &body[..end];
    match name {
        ['#', 'x' | 'X', hex @ ..] => !hex.is_empty() && hex.iter().all(char::is_ascii_hexdigit),
        ['#', dec @ ..] => !dec.is_empty() && dec.iter().all(char::is_ascii_digit),
        [first, more @ ..] => {
            first.is_ascii_alphabetic() && more.iter().all(char::is_ascii_alphanumeric)
        }
        [] => false,
    }
}

/// Plain text escaped as Markdown text (an image's alt text, a link's
/// text to compare with its address).
pub(crate) fn escape_text(s: &str) -> String {
    let mut i = Inlines::default();
    i.text(s, Style::default());
    i.finish()
        .into_iter()
        .map(|x| match x {
            Inline::Text(t, _) => t,
            _ => String::new(),
        })
        .collect()
}

/// Where inline content goes: what a line break becomes there.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Context {
    /// A paragraph: a backslash at the end of the line.
    Paragraph,
    /// A heading: one line, so a space.
    Heading,
    /// A table cell: one line, so `<br>`.
    Cell,
}

/// `items` as Markdown, in `ctx`. A paragraph's lines are separated by
/// `\n` and each is escaped for where it starts.
pub(crate) fn write(items: &[Inline], ctx: Context) -> String {
    let mut out = String::new();
    let mut stack = vec![];
    write_items(items, ctx, &mut out, &mut stack, 0);
    transition(&mut out, &mut stack, 0, Style::default());
    match ctx {
        Context::Paragraph => out
            .split('\n')
            .map(escape_line_start)
            .collect::<Vec<_>>()
            .join("\n"),
        Context::Heading => escape_heading_end(out.trim()),
        Context::Cell => out,
    }
}

fn write_items(
    items: &[Inline],
    ctx: Context,
    out: &mut String,
    stack: &mut Vec<Mark>,
    base: usize,
) {
    let items = fix_flanking(items);
    for (i, item) in items.iter().enumerate() {
        match item {
            Inline::Text(t, st) => {
                transition(out, stack, base, *st);
                out.push_str(t);
            }
            Inline::Code(c, st) => {
                // A delimiter between a word and a code span (`` ` `` is
                // punctuation) can neither open nor close emphasis: glued
                // to a word, the code keeps only the emphasis already open
                // before it, or still open after it.
                let mut st = *st;
                if out.chars().last().is_some_and(is_word) {
                    st = st.common(open_style(stack));
                }
                let next = items.get(i + 1);
                if next.and_then(first_char).is_some_and(is_word) {
                    st = st.common(style_of(next));
                }
                transition(out, stack, base, st);
                if ctx == Context::Cell && c.contains("\\|") {
                    // A cell's `\|` is an escaped pipe (the table keeps
                    // an escape it finds), so in a code span the backslash
                    // would be lost: inline HTML, as text, keeps it.
                    out.push_str("<code>");
                    out.push_str(&escape_text(c));
                    out.push_str("</code>");
                } else {
                    write_code(c, out);
                }
            }
            Inline::Link {
                href,
                title,
                content,
            } => {
                // Emphasis around a link glued to a word could not open or
                // close there (`[` and `)` are punctuation): it goes inside.
                let glued = |c: Option<char>| c.is_some_and(is_word);
                let next = items.get(i + 1).and_then(first_char);
                let outer = if glued(out.chars().last()) || glued(next) {
                    Style::default()
                } else {
                    link_style(content)
                };
                transition(out, stack, base, outer);
                write_link(href, title, content, ctx, out, stack);
            }
            Inline::Image { src, alt, title } => {
                transition(out, stack, base, Style::default());
                out.push_str("![");
                out.push_str(&escape_text(alt));
                out.push_str("](");
                out.push_str(&destination(src));
                write_title(title, out);
                out.push(')');
            }
            Inline::Break => {
                transition(out, stack, base, Style::default());
                out.push_str(match ctx {
                    Context::Paragraph => "\\\n",
                    Context::Heading => " ",
                    Context::Cell => "<br>",
                });
            }
            Inline::Tag(t) => {
                transition(out, stack, base, Style::default());
                out.push_str(t);
            }
        }
    }
}

/// Neither whitespace nor punctuation: next to a delimiter, a character
/// that decides whether it can open or close emphasis.
fn is_word(c: char) -> bool {
    !is_ws(c) && !c.is_whitespace() && c.is_alphanumeric()
}

/// The first character `item` is written with.
fn first_char(item: &Inline) -> Option<char> {
    match item {
        Inline::Text(t, _) => t.chars().next(),
        Inline::Code(..) => Some('`'),
        Inline::Link { .. } => Some('['),
        Inline::Image { .. } => Some('!'),
        Inline::Break => Some('\n'),
        Inline::Tag(t) => t.chars().next(),
    }
}

/// The last character `item` is written with.
fn last_char(item: &Inline) -> Option<char> {
    match item {
        Inline::Text(t, _) => t.chars().last(),
        Inline::Code(..) => Some('`'),
        Inline::Link { .. } | Inline::Image { .. } => Some(')'),
        Inline::Break => Some('\n'),
        Inline::Tag(t) => t.chars().last(),
    }
}

/// The emphasis open in `stack`.
fn open_style(stack: &[Mark]) -> Style {
    Style {
        bold: stack.contains(&Mark::Bold),
        italic: stack.contains(&Mark::Italic),
        strike: stack.contains(&Mark::Strike),
        code: false,
    }
}

fn style_of(item: Option<&Inline>) -> Style {
    match item {
        Some(Inline::Text(_, st)) => *st,
        _ => Style::default(),
    }
}

/// Emphasis cannot open just before punctuation that follows a word
/// character, nor close just after punctuation a word character follows
/// (CommonMark's flanking rules): `x**"y"**z` shows its asterisks. Such
/// punctuation at the start or end of an emphasized run moves out of the
/// emphasis it would break, keeping only what the run and its neighbour
/// share, so the delimiters fall between punctuation and a word.
fn fix_flanking(items: &[Inline]) -> Vec<Inline> {
    let punct = |c: char| !is_word(c) && !c.is_whitespace();
    let mut out: Vec<Inline> = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let Inline::Text(t, st) = item else {
            out.push(item.clone());
            continue;
        };
        if !(st.bold || st.italic || st.strike) {
            out.push(item.clone());
            continue;
        }
        let mut body = t.as_str();
        // Leading punctuation after a word character.
        if out.last().and_then(last_char).is_some_and(is_word) {
            // Spaces after it too: emphasis cannot open before a space.
            let n = body.len() - body.trim_start_matches(|c| punct(c) || c == ' ').len();
            if n > 0 {
                let (lead, rest) = body.split_at(n);
                let shared = st.common(style_of(out.last()));
                out.push(Inline::Text(lead.to_string(), shared));
                body = rest;
            }
        }
        // Trailing punctuation before a word character.
        let mut tail = None;
        if items.get(i + 1).and_then(first_char).is_some_and(is_word) {
            let kept = body.trim_end_matches(punct).len();
            if kept < body.len() {
                let (rest, trail) = body.split_at(kept);
                tail = Some(Inline::Text(
                    trail.to_string(),
                    st.common(style_of(items.get(i + 1))),
                ));
                body = rest;
            }
        }
        if !body.is_empty() {
            out.push(Inline::Text(body.to_string(), *st));
        }
        out.extend(tail);
    }
    out
}

/// The emphasis every run of a link's text has: written around the link.
fn link_style(content: &[Inline]) -> Style {
    let mut common: Option<Style> = None;
    for i in content {
        if let Inline::Text(_, st) | Inline::Code(_, st) = i {
            common = Some(common.map_or(*st, |c| c.common(*st)));
        }
    }
    common.unwrap_or_default()
}

fn write_link(
    href: &str,
    title: &str,
    content: &[Inline],
    ctx: Context,
    out: &mut String,
    stack: &mut Vec<Mark>,
) {
    // Text that is the address itself: an autolink.
    let only_text = match content {
        [Inline::Text(t, _)] => Some(t.as_str()),
        _ => None,
    };
    let autolink = only_text.is_some_and(|t| {
        let plain = href.strip_prefix("mailto:").unwrap_or(href);
        title.is_empty()
            && (t == escape_text(href) || (plain != href && t == escape_text(plain)))
            && (href.starts_with("http://")
                || href.starts_with("https://")
                || href.starts_with("mailto:"))
            && !href.contains(|c: char| {
                c.is_whitespace() || c.is_control() || c == '<' || c == '>' || c == '|'
            })
    });
    if autolink {
        out.push('<');
        out.push_str(href);
        out.push('>');
        return;
    }
    let base = stack.len();
    out.push('[');
    write_items(content, ctx, out, stack, base);
    // Emphasis opened inside the brackets closes there: the caller opened
    // what goes around the link before `[`.
    transition(out, stack, base, Style::default());
    out.push_str("](");
    out.push_str(&destination(href));
    write_title(title, out);
    out.push(')');
}

fn write_title(title: &str, out: &mut String) {
    let t: String = title
        .split(is_ws)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if t.is_empty() {
        return;
    }
    out.push_str(" \"");
    for c in t.chars() {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
}

/// A link or image address as a Markdown destination: characters that
/// would end or break it percent-encoded.
fn destination(url: &str) -> String {
    let mut out = String::new();
    for c in url.trim().chars() {
        match c {
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '\\' => out.push_str("%5C"),
            c if c.is_control() || c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    out
}

fn write_code(c: &str, out: &mut String) {
    let longest = c.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = c.starts_with('`') || c.ends_with('`');
    out.push_str(&fence);
    if pad {
        out.push(' ');
    }
    out.push_str(c);
    if pad {
        out.push(' ');
    }
    out.push_str(&fence);
}

/// Close the delimiters `target` does not have (above `base`, which the
/// caller keeps open) and open those it adds. Spaces before a closing
/// delimiter move after it, where emphasis can end.
fn transition(out: &mut String, stack: &mut Vec<Mark>, base: usize, target: Style) {
    let keep = base
        + stack
            .get(base..)
            .unwrap_or_default()
            .iter()
            .take_while(|m| target.has(**m))
            .count();
    if keep < stack.len() {
        let n = out.trim_end_matches(' ').len();
        let spaces = out.split_off(n);
        for m in stack.drain(keep..).rev() {
            out.push_str(m.delim());
        }
        out.push_str(&spaces);
    }
    for m in Mark::ALL {
        if target.has(m) && !stack.contains(&m) {
            out.push_str(m.delim());
            stack.push(m);
        }
    }
}

/// A paragraph line escaped where its start would make it something else:
/// a heading, quote, list item, rule or setext underline.
pub(crate) fn escape_line_start(line: &str) -> String {
    let b = line.as_bytes();
    let first = b.first().copied();
    let second = b.get(1).copied();
    let blank_after = |c: Option<u8>| matches!(c, None | Some(b' ' | b'\t'));
    let only = |ch: u8| line.bytes().all(|c| c == ch || c == b' ' || c == b'\t');
    let prefix = match first {
        Some(b'#') => {
            let hashes = line.bytes().take_while(|&c| c == b'#').count();
            hashes <= 6 && blank_after(b.get(hashes).copied())
        }
        Some(b'>') => true,
        Some(b'+') => blank_after(second),
        Some(b'-') => blank_after(second) || only(b'-'),
        Some(b'=') => only(b'='),
        _ => false,
    };
    if prefix {
        return format!("\\{line}");
    }
    // An ordered list marker: up to nine digits, then `.` or `)`.
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if (1..=9).contains(&digits)
        && matches!(b.get(digits), Some(b'.' | b')'))
        && blank_after(b.get(digits + 1).copied())
    {
        let (num, rest) = line.split_at(digits);
        return format!("{num}\\{rest}");
    }
    line.to_string()
}

/// Heading text whose closing `#`s would be read as a closing sequence.
fn escape_heading_end(text: &str) -> String {
    let stripped = text.trim_end_matches('#');
    if stripped.len() == text.len() || !(stripped.is_empty() || stripped.ends_with(' ')) {
        return text.to_string();
    }
    format!(
        "{stripped}\\{}",
        text.get(stripped.len()..).unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bold() -> Style {
        Style {
            bold: true,
            ..Style::default()
        }
    }

    #[test]
    fn whitespace_collapses_and_moves_out_of_emphasis() {
        let mut i = Inlines::default();
        i.text("  Hello\n\t", Style::default());
        i.text(" big ", bold());
        i.text(" world ", Style::default());
        assert_eq!(
            write(&i.finish(), Context::Paragraph),
            "Hello **big** world"
        );
    }

    #[test]
    fn markdown_characters_in_text_are_escaped() {
        assert_eq!(
            escape_text(r"a*b [c] `d` <e> ~f~ $5 \ snake_case _x_ &amp; & co"),
            r"a\*b \[c\] \`d\` \<e> \~f\~ \$5 \\ snake_case \_x\_ \&amp; & co"
        );
    }

    #[test]
    fn line_starts_are_escaped() {
        for (line, want) in [
            ("# not a heading", r"\# not a heading"),
            ("#hashtag", "#hashtag"),
            ("> not a quote", r"\> not a quote"),
            ("- not an item", r"\- not an item"),
            ("-5 degrees", "-5 degrees"),
            ("---", r"\---"),
            ("===", r"\==="),
            ("+ x", r"\+ x"),
            ("1. not a list", r"1\. not a list"),
            ("2) nor this", r"2\) nor this"),
            ("1.5 litres", "1.5 litres"),
            ("2024. A year", r"2024\. A year"),
        ] {
            assert_eq!(escape_line_start(line), want, "{line:?}");
        }
    }

    #[test]
    fn heading_closing_hashes_are_escaped() {
        assert_eq!(escape_heading_end("Learn C#"), "Learn C#");
        assert_eq!(escape_heading_end("Issue #"), r"Issue \#");
        assert_eq!(escape_heading_end("##"), r"\##");
    }

    #[test]
    fn adjacent_runs_of_one_style_are_one_span() {
        let mut i = Inlines::default();
        i.text("a", bold());
        i.text("b", bold());
        assert_eq!(write(&i.finish(), Context::Paragraph), "**ab**");
    }

    #[test]
    fn code_spans_fence_backticks_and_join() {
        let code = Style {
            code: true,
            ..Style::default()
        };
        let mut i = Inlines::default();
        i.text("use ", Style::default());
        i.text("a `b`", code);
        i.text(" c", code);
        assert_eq!(write(&i.finish(), Context::Paragraph), "use ``a `b` c``");
    }

    #[test]
    fn links_and_autolinks() {
        let mut c = Inlines::default();
        c.text("the docs", bold());
        let mut i = Inlines::default();
        i.text("See ", Style::default());
        i.link("https://x.org/a b(1)".into(), "T \"q\"".into(), c);
        i.text(" and ", Style::default());
        let mut c = Inlines::default();
        c.text("https://x.org", Style::default());
        i.link("https://x.org".into(), String::new(), c);
        assert_eq!(
            write(&i.finish(), Context::Paragraph),
            "See **[the docs](https://x.org/a%20b%281%29 \"T \\\"q\\\"\")** and <https://x.org>"
        );
        // An autolink holds no control characters: the address is a link's.
        let mut c = Inlines::default();
        c.text("https://x.org/\u{1}", Style::default());
        let mut i = Inlines::default();
        i.link("https://x.org/\u{1}".into(), String::new(), c);
        let m = write(&i.finish(), Context::Paragraph);
        assert!(
            m.starts_with('[') && m.ends_with("](https://x.org/)"),
            "{m:?}"
        );
    }

    #[test]
    fn breaks_by_context() {
        let mut i = Inlines::default();
        i.text("a ", Style::default());
        i.line_break();
        i.text(" 1. b", Style::default());
        i.line_break();
        let items = i.finish();
        assert_eq!(write(&items, Context::Paragraph), "a\\\n1\\. b");
        assert_eq!(write(&items, Context::Cell), "a<br>1. b");
        assert_eq!(write(&items, Context::Heading), "a 1. b");
    }

    #[test]
    fn entities_need_a_name_and_semicolon() {
        let ent = |s: &str| looks_like_entity(&s.chars().collect::<Vec<_>>());
        assert!(ent("amp;"));
        assert!(ent("#123;"));
        assert!(ent("#x1F;"));
        assert!(!ent(" x;"));
        assert!(!ent("#;"));
        assert!(!ent("amp"));
    }
}
