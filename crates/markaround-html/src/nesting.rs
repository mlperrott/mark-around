//! A linear look at how deep HTML nests, before parsing it: the parser's
//! time grows with the square of the depth.
//!
//! The scan tokenizes as the parser does (comments, quoted attribute
//! values, raw text such as `<script>` and `<style>`, `/>` in SVG and
//! MathML) and keeps a stack of open elements as the parser's rules for
//! the common cases do: the elements a new tag or an end tag closes, and
//! what changes in SVG, MathML, tables and selects. Where it cannot tell
//! how the parser reads what follows (say a `<style>` inside a
//! `<select>`) it counts everything after and closes nothing.
//!
//! It does not follow every rule for misnested tags (the adoption agency
//! moves elements about), so a crafted tag soup can nest deeper than it
//! counts: the parse's work budget (`parse.rs`) bounds that.

use crate::MAX_NESTING;

/// Elements that hold nothing: never open.
const VOID: &[&str] = &[
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "frame", "hr", "image", "img",
    "input", "keygen", "link", "meta", "param", "source", "track", "wbr",
];

/// Elements whose content is text up to their end tag (`script` aside).
const RAW: &[&str] = &[
    "iframe", "noembed", "noframes", "noscript", "style", "textarea", "title", "xmp",
];

/// Formatting elements: closed out of order, the parser opens them again.
const FORMATTING: &[&str] = &[
    "a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u",
];

/// The parser's special elements: an end tag it closes by name alone
/// does not close past one.
#[rustfmt::skip]
const SPECIAL: &[&str] = &[
    "address", "applet", "area", "article", "aside", "base", "basefont", "bgsound",
    "blockquote", "body", "br", "button", "caption", "center", "col", "colgroup", "dd",
    "details", "dir", "div", "dl", "dt", "embed", "fieldset", "figcaption", "figure", "footer",
    "form", "frame", "frameset", "h1", "h2", "h3", "h4", "h5", "h6", "head", "header", "hgroup",
    "hr", "html", "iframe", "img", "input", "isindex", "li", "link", "listing", "main",
    "marquee", "menu", "meta", "nav", "noembed", "noframes", "noscript", "object", "ol", "p",
    "param", "plaintext", "pre", "script", "section", "select", "source", "style", "summary",
    "table", "tbody", "td", "template", "textarea", "tfoot", "th", "thead", "title", "tr",
    "track", "ul", "wbr", "xmp",
];

/// End tags that close the element of their name, and everything inside
/// it, when it is in scope.
#[rustfmt::skip]
const CLOSE_IN_SCOPE: &[&str] = &[
    "address", "applet", "article", "aside", "blockquote", "button", "caption", "center", "dd",
    "details", "dialog", "dir", "div", "dl", "dt", "fieldset", "figcaption", "figure", "footer",
    "h1", "h2", "h3", "h4", "h5", "h6", "header", "hgroup", "li", "listing", "main", "marquee",
    "menu", "nav", "object", "ol", "p", "pre", "search", "section", "summary", "table", "tbody",
    "td", "template", "tfoot", "th", "thead", "tr", "ul",
];

/// Start tags that close an open `<p>` first.
#[rustfmt::skip]
const CLOSES_P: &[&str] = &[
    "address", "article", "aside", "blockquote", "center", "details", "dialog", "dir", "div",
    "dl", "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5",
    "h6", "header", "hgroup", "li", "dd", "dt", "listing", "main", "menu", "nav", "ol", "p",
    "pre", "search", "section", "summary", "ul",
];

/// Table parts: the parser ignores them outside a table.
const TABLE_PARTS: &[&str] = &[
    "caption", "colgroup", "tbody", "td", "tfoot", "th", "thead", "tr",
];

/// Start tags that leave SVG and MathML (`font` only with some
/// attributes).
#[rustfmt::skip]
const BREAKOUT: &[&str] = &[
    "b", "big", "blockquote", "body", "br", "center", "code", "dd", "div", "dl", "dt", "em",
    "embed", "h1", "h2", "h3", "h4", "h5", "h6", "head", "hr", "i", "img", "li", "listing",
    "menu", "meta", "nobr", "ol", "p", "pre", "ruby", "s", "small", "span", "strike", "strong",
    "sub", "sup", "table", "tt", "u", "ul", "var",
];

const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];

/// What an element is, or what its content is read as.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ns {
    Html,
    Svg,
    Math,
    /// Could be read either way: everything in it counts, nothing closes.
    Unsure,
}

struct Open {
    name: String,
    ns: Ns,
    /// How its content is read.
    inner: Ns,
}

impl Open {
    fn html(&self, names: &[&str]) -> bool {
        self.ns == Ns::Html && names.contains(&self.name.as_str())
    }

    /// An SVG or MathML element whose content is HTML.
    fn integration_point(&self) -> bool {
        match self.ns {
            Ns::Svg => ["foreignobject", "desc", "title"].contains(&self.name.as_str()),
            Ns::Math => {
                ["mi", "mo", "mn", "ms", "mtext", "annotation-xml"].contains(&self.name.as_str())
            }
            _ => false,
        }
    }
}

/// Which elements end a search of the open elements for the one an end
/// tag closes.
#[derive(Clone, Copy)]
enum Scope {
    /// The parser's default scope, plus `extra`.
    Default(&'static [&'static str]),
    /// `html`, `table` and `template`.
    Table,
    /// Special elements: an end tag closing by name alone.
    Special,
}

impl Scope {
    fn stops(self, e: &Open) -> bool {
        // In a `<select>`, the parser ignores what would close past it.
        if e.html(&["select"]) {
            return true;
        }
        match self {
            Scope::Default(extra) => {
                e.integration_point()
                    || e.html(&[
                        "applet", "caption", "html", "table", "td", "th", "marquee", "object",
                        "template",
                    ])
                    || e.html(extra)
            }
            Scope::Table => e.html(&["html", "table", "template"]),
            Scope::Special => e.html(SPECIAL),
        }
    }
}

/// False if `html` may nest deeper than `MAX_NESTING`.
pub(crate) fn nesting_ok(html: &str) -> bool {
    depth(html, MAX_NESTING) <= MAX_NESTING
}

/// The deepest the parser's open elements may go (the `<html>` and
/// `<body>` it adds aside), or some number over `cap` once that is passed.
pub(crate) fn depth(html: &str, cap: usize) -> usize {
    let b = html.as_bytes();
    let mut s = Scan {
        open: vec![],
        deepest: 0,
    };
    let mut i = 0;
    while let Some(lt) = b.get(i..).and_then(|r| r.iter().position(|&c| c == b'<')) {
        i += lt + 1;
        let ctx = s.ctx();
        let rest = b.get(i..).unwrap_or_default();
        // Where the parser may be reading text, a comment may not be one.
        if rest.starts_with(b"!--") && ctx != Ns::Unsure {
            i = comment_end(b, i);
            continue;
        }
        // CDATA where the parser's current element is SVG or MathML.
        let foreign = s
            .open
            .last()
            .is_some_and(|e| matches!(e.ns, Ns::Svg | Ns::Math));
        if rest.starts_with(b"![CDATA[") && foreign {
            i = find(b, i, b"]]>").map_or(b.len(), |e| e + 3);
            continue;
        }
        if rest.starts_with(b"!") || rest.starts_with(b"?") {
            // A bogus comment, or a DOCTYPE.
            i = find(b, i, b">").map_or(b.len(), |e| e + 1);
            continue;
        }
        let close = rest.first() == Some(&b'/');
        let start = i + usize::from(close);
        if !b.get(start).is_some_and(u8::is_ascii_alphabetic) {
            if close {
                // `</>` is nothing; `</` and anything else a bogus comment.
                i = find(b, i, b">").map_or(b.len(), |e| e + 1);
            }
            continue;
        }
        let len = b
            .get(start..)
            .unwrap_or_default()
            .iter()
            .take_while(|c| !matches!(c, b'\t' | b'\n' | b'\x0c' | b' ' | b'/' | b'>'))
            .count();
        let name = String::from_utf8_lossy(b.get(start..start + len).unwrap_or_default())
            .to_ascii_lowercase();
        // Where the parser may be reading text, a quote may not start a
        // value: the tag ends at the first `>`, which is never later than
        // where the parser ends it.
        let end = if ctx == Ns::Unsure {
            find(b, start + len, b">").map(|e| (e + 1, false))
        } else {
            tag_end(b, start + len)
        };
        let Some((end, self_closing)) = end else {
            // A tag cut off by the end of the HTML is dropped.
            break;
        };
        i = end;
        if close {
            s.end_tag(&name);
            continue;
        }
        match s.start_tag(name, self_closing) {
            Content::Markup => {}
            Content::Text(name) => i = raw_end(b, i, &name),
            Content::Script => i = script_end(b, i),
            Content::Rest => break,
        }
        if s.deepest > cap {
            break;
        }
    }
    s.deepest
}

/// How what follows a start tag reads.
enum Content {
    Markup,
    /// Text up to the end tag of this name.
    Text(String),
    /// Script data, up to `</script>`.
    Script,
    /// Text to the end (`<plaintext>`).
    Rest,
}

struct Scan {
    open: Vec<Open>,
    deepest: usize,
}

impl Scan {
    fn ctx(&self) -> Ns {
        self.open.last().map_or(Ns::Html, |e| e.inner)
    }

    fn any_open(&self, name: &str) -> bool {
        self.open.iter().any(|e| e.ns == Ns::Html && e.name == name)
    }

    fn push(&mut self, name: String, ns: Ns, inner: Ns) {
        self.open.push(Open { name, ns, inner });
        self.deepest = self.deepest.max(self.open.len());
    }

    fn start_tag(&mut self, name: String, self_closing: bool) -> Content {
        match self.ctx() {
            Ns::Unsure => {
                self.push(name, Ns::Unsure, Ns::Unsure);
                Content::Markup
            }
            ns @ (Ns::Svg | Ns::Math) => {
                if BREAKOUT.contains(&name.as_str()) {
                    // The parser leaves SVG or MathML, then reads the tag
                    // as HTML.
                    while self
                        .open
                        .last()
                        .is_some_and(|e| e.ns != Ns::Html && !e.integration_point())
                    {
                        self.open.pop();
                    }
                    return self.html_start_tag(name, self_closing);
                } else if name == "font" {
                    // Leaves only with color, face or size attributes.
                    self.push(name, Ns::Unsure, Ns::Unsure);
                } else if !self_closing {
                    let e = Open {
                        name,
                        ns,
                        inner: ns,
                    };
                    let inner = if e.name == "annotation-xml" {
                        // HTML, or not, by its encoding attribute.
                        Ns::Unsure
                    } else if e.integration_point() {
                        Ns::Html
                    } else {
                        ns
                    };
                    self.push(e.name, ns, inner);
                }
                Content::Markup
            }
            Ns::Html => self.html_start_tag(name, self_closing),
        }
    }

    fn html_start_tag(&mut self, name: String, self_closing: bool) -> Content {
        let n = name.as_str();
        // A `<select>` reads some of these as markup; a `<frameset>` reads
        // all but `<noframes>` as markup.
        let unsure_text = self.any_open("select") || self.any_open("frameset");
        if n == "script" {
            if self.any_open("frameset") {
                self.push(name, Ns::Html, Ns::Unsure);
                return Content::Markup;
            }
            return Content::Script;
        }
        if RAW.contains(&n) || n == "plaintext" {
            let sure = !unsure_text
                || (n == "textarea" && !self.any_open("frameset"))
                || (n == "noframes" && !self.any_open("select"));
            if !sure {
                self.push(name, Ns::Html, Ns::Unsure);
                return Content::Markup;
            }
            if n == "plaintext" {
                return Content::Rest;
            }
            return Content::Text(name);
        }
        if n == "svg" || n == "math" {
            if !self_closing {
                let ns = if n == "svg" { Ns::Svg } else { Ns::Math };
                self.push(name, ns, ns);
            }
            return Content::Markup;
        }
        if TABLE_PARTS.contains(&n)
            && !self.in_scope(|e| e.html(&["table", "template"]), Scope::Table)
        {
            // Outside a table (or template), the parser ignores them.
            return Content::Markup;
        }
        if CLOSES_P.contains(&n) {
            self.close(|e| e.html(&["p"]), Scope::Default(&["button"]));
        }
        match n {
            _ if HEADINGS.contains(&n) => {
                if self.open.last().is_some_and(|e| e.html(HEADINGS)) {
                    self.open.pop();
                }
            }
            "li" => self.close_item(&["li"]),
            "dd" | "dt" => self.close_item(&["dd", "dt"]),
            "option" | "optgroup" => {
                if self.open.last().is_some_and(|e| e.html(&["option"])) {
                    self.open.pop();
                }
            }
            "table" => {
                // In a table (not in one of its cells), a table ends it.
                if self.open.last().is_some_and(|e| {
                    e.html(&["table", "tbody", "thead", "tfoot", "tr", "colgroup"])
                }) {
                    self.close(|e| e.html(&["table"]), Scope::Table);
                }
            }
            _ => {}
        }
        if !VOID.contains(&n) {
            self.push(name, Ns::Html, Ns::Html);
        }
        Content::Markup
    }

    /// A new list item or definition closes the last one, unless a special
    /// element other than `address`, `div` or `p` is open inside it.
    fn close_item(&mut self, names: &[&str]) {
        for at in (0..self.open.len()).rev() {
            let Some(e) = self.open.get(at) else { return };
            if e.html(names) {
                self.pop_to(at);
                return;
            }
            if e.ns == Ns::Unsure || (e.html(SPECIAL) && !e.html(&["address", "div", "p"])) {
                return;
            }
        }
    }

    fn end_tag(&mut self, name: &str) {
        if self.ctx() == Ns::Unsure {
            return;
        }
        // In SVG or MathML: `</p>` and `</br>` leave it.
        if matches!(self.ctx(), Ns::Svg | Ns::Math) && (name == "p" || name == "br") {
            while self
                .open
                .last()
                .is_some_and(|e| e.ns != Ns::Html && !e.integration_point())
            {
                self.open.pop();
            }
        }
        // The SVG and MathML elements on top close by name first.
        if self.open.last().is_some_and(|e| e.ns != Ns::Html) {
            for at in (0..self.open.len()).rev() {
                let Some(e) = self.open.get(at) else { return };
                if e.ns == Ns::Html {
                    break;
                }
                if e.name == name {
                    self.open.truncate(at);
                    return;
                }
            }
        }
        match name {
            "body" | "html" | "head" | "br" => {}
            "form" => {
                // Closes the form alone.
                if let Some(at) = self.find(|e| e.html(&["form"]), Scope::Default(&[])) {
                    self.open.remove(at);
                }
            }
            "p" => self.close(|e| e.html(&["p"]), Scope::Default(&["button"])),
            "li" => self.close(|e| e.html(&["li"]), Scope::Default(&["ol", "ul"])),
            _ if HEADINGS.contains(&name) => {
                self.close(|e| e.html(HEADINGS), Scope::Default(&[]));
            }
            _ if [
                "table", "tbody", "thead", "tfoot", "tr", "td", "th", "caption", "template",
            ]
            .contains(&name) =>
            {
                self.close(|e| e.html(&[name]), Scope::Table);
            }
            _ if CLOSE_IN_SCOPE.contains(&name) => {
                self.close(|e| e.html(&[name]), Scope::Default(&[]));
            }
            _ => self.close(|e| e.html(&[name]), Scope::Special),
        }
    }

    /// The nearest open element that `is`, if nothing that ends `scope`
    /// comes first.
    fn find(&self, is: impl Fn(&Open) -> bool, scope: Scope) -> Option<usize> {
        for (at, e) in self.open.iter().enumerate().rev() {
            if is(e) {
                return Some(at);
            }
            if scope.stops(e) {
                return None;
            }
        }
        None
    }

    fn in_scope(&self, is: impl Fn(&Open) -> bool, scope: Scope) -> bool {
        self.find(is, scope).is_some()
    }

    /// Close the nearest open element that `is`, and those inside it.
    fn close(&mut self, is: impl Fn(&Open) -> bool, scope: Scope) {
        if let Some(at) = self.find(is, scope) {
            self.pop_to(at);
        }
    }

    /// Close the element at `at` and those inside it. Formatting elements
    /// inside it stay open: the parser opens them again.
    fn pop_to(&mut self, at: usize) {
        let inside: Vec<Open> = self.open.drain(at..).skip(1).collect();
        self.open
            .extend(inside.into_iter().filter(|e| e.html(FORMATTING)));
    }
}

/// After the tag name at `i`: the end of the tag and whether it ends in
/// `/>`, or None if the HTML ends first. Quoted attribute values may hold
/// `>`.
fn tag_end(b: &[u8], mut i: usize) -> Option<(usize, bool)> {
    let ws = |c: u8| matches!(c, b'\t' | b'\n' | b'\x0c' | b' ');
    loop {
        // Before an attribute's name.
        match *b.get(i)? {
            c if ws(c) => i += 1,
            b'/' => {
                i += 1;
                if *b.get(i)? == b'>' {
                    return Some((i + 1, true));
                }
            }
            b'>' => return Some((i + 1, false)),
            _ => {
                // The name: a first `=` is part of it.
                i += 1;
                while !matches!(
                    *b.get(i)?,
                    b'\t' | b'\n' | b'\x0c' | b' ' | b'/' | b'>' | b'='
                ) {
                    i += 1;
                }
                while ws(*b.get(i)?) {
                    i += 1;
                }
                if *b.get(i)? != b'=' {
                    continue;
                }
                i += 1;
                while ws(*b.get(i)?) {
                    i += 1;
                }
                match *b.get(i)? {
                    q @ (b'"' | b'\'') => {
                        i = find(b, i + 1, &[q])? + 1;
                    }
                    b'>' => return Some((i + 1, false)),
                    _ => {
                        while !matches!(*b.get(i)?, b'\t' | b'\n' | b'\x0c' | b' ' | b'>') {
                            i += 1;
                        }
                    }
                }
            }
        }
    }
}

/// After `<` at `i - 1` and `!--` at `i`: just past the comment's end.
fn comment_end(b: &[u8], i: usize) -> usize {
    // `<!-->` and `<!--->` end at once; `--!>` ends one too.
    let dashes = find(b, i + 1, b"-->").map(|e| e + 3);
    let bang = find(b, i + 3, b"--!>").map(|e| e + 4);
    match (dashes, bang) {
        (Some(a), Some(c)) => a.min(c),
        (a, c) => a.or(c).unwrap_or(b.len()),
    }
}

/// Just past the end tag that ends raw text named `name` from `i`.
fn raw_end(b: &[u8], mut i: usize, name: &str) -> usize {
    loop {
        let Some(at) = find(b, i, b"</") else {
            return b.len();
        };
        i = at + 2;
        if let Some(end) = end_tag_named(b, i, name) {
            return end;
        }
    }
}

/// If an end tag named `name` follows `</` at `i`: just past it.
fn end_tag_named(b: &[u8], i: usize, name: &str) -> Option<usize> {
    let after = i + name.len();
    let named = b
        .get(i..after)
        .is_some_and(|n| n.eq_ignore_ascii_case(name.as_bytes()));
    if !named
        || !matches!(
            b.get(after),
            Some(b'\t' | b'\n' | b'\x0c' | b' ' | b'/' | b'>')
        )
    {
        return None;
    }
    Some(tag_end(b, after).map_or(b.len(), |(end, _)| end))
}

/// Just past the `</script>` that ends script data from `i`: `<!--` and
/// a `<script>` inside it hide the next `</script>`.
fn script_end(b: &[u8], mut i: usize) -> usize {
    #[derive(PartialEq)]
    enum State {
        Data,
        Escaped,
        DoubleEscaped,
    }
    let mut state = State::Data;
    // Dashes just read, in an escape.
    let mut dashes = 0;
    while let Some(&c) = b.get(i) {
        i += 1;
        match c {
            b'-' => {
                dashes += 1;
                continue;
            }
            b'>' if dashes >= 2 && state != State::Data => state = State::Data,
            b'<' => {
                if state == State::Data && b.get(i..).is_some_and(|r| r.starts_with(b"!--")) {
                    state = State::Escaped;
                    i += 3;
                    dashes = 2;
                    continue;
                }
                if b.get(i) == Some(&b'/') {
                    if state != State::DoubleEscaped {
                        if let Some(end) = end_tag_named(b, i + 1, "script") {
                            return end;
                        }
                    } else if script_word(b, i + 1) {
                        state = State::Escaped;
                    }
                } else if state == State::Escaped && script_word(b, i) {
                    state = State::DoubleEscaped;
                }
            }
            _ => {}
        }
        dashes = 0;
    }
    b.len()
}

/// `script` at `i`, then white space, `/` or `>`.
fn script_word(b: &[u8], i: usize) -> bool {
    b.get(i..i + 6)
        .is_some_and(|n| n.eq_ignore_ascii_case(b"script"))
        && matches!(
            b.get(i + 6),
            Some(b'\t' | b'\n' | b'\x0c' | b' ' | b'/' | b'>')
        )
}

fn find(b: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    b.get(from..)?
        .windows(pat.len())
        .position(|w| w == pat)
        .map(|p| p + from)
}
