//! The HTML tree, walked into Markdown blocks (`markdown::Block`) and
//! inline content (`inline::Inlines`).
//!
//! Flow content (a body, a list item, a quote) is a sequence of blocks;
//! inline content between blocks becomes a paragraph. An inline element
//! that holds a block (Google Docs wraps its whole clipboard in a `<b>`)
//! is passed through, its children walked as flow. Inside a heading or a
//! table cell, which hold one line, a block boundary is a line break.
//!
//! What the HTML only styles is read from its `style` attribute too:
//! `font-weight`, `font-style`, `text-decoration: line-through`, and a
//! monospace `font-family` (inline code; a block in a monospace font with
//! `white-space: pre` is a code block, as code editors copy it). Word's
//! list paragraphs (`mso-list`) become lists.

use crate::inline::{self, is_ws, Context, Inline, Inlines, Style};
use crate::markdown::{Block, Item, List};
use markaround_table::Align;
use markup5ever_rcdom::{Handle, Node, NodeData};
use std::collections::HashSet;

/// Elements nested deeper than this have their text taken as it is,
/// without walking them (the walk recurses).
const MAX_DEPTH: usize = 96;

/// The most columns (and rows one cell spans) a table is given, against
/// `colspan="1000"`.
const MAX_SPAN: usize = 64;

/// The most cells a table may have (rows by its widest row's columns),
/// and the most text its padded Markdown may take: a larger table pastes
/// as its cells' content, as a table for layout does. Padding every cell
/// of a column to its widest grows with rows times columns.
const MAX_CELLS: usize = 20_000;
const MAX_TABLE_TEXT: usize = 4 << 20;

/// Elements whose content is not shown, or not text.
pub(crate) const SKIPPED: &[&str] = &[
    "head", "script", "style", "noscript", "template", "title", "meta", "link", "base", "iframe",
    "object", "embed", "svg", "canvas", "audio", "video", "source", "track", "select", "option",
    "optgroup", "textarea", "button", "datalist", "map", "area", "xml", "param", "input",
    "colgroup", "col", "rp", "frameset", "frame", "dialog",
];

/// Block-level elements: they start and end a line of text.
const BLOCKS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "body",
    "caption",
    "center",
    "dd",
    "details",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "header",
    "hgroup",
    "hr",
    "html",
    "legend",
    "li",
    "listing",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "plaintext",
    "pre",
    "search",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "ul",
    "xmp",
];

pub(crate) fn tag(node: &Node) -> Option<&str> {
    match &node.data {
        NodeData::Element { name, .. } => Some(&name.local),
        _ => None,
    }
}

pub(crate) fn attr(node: &Node, name: &str) -> Option<String> {
    match &node.data {
        NodeData::Element { attrs, .. } => attrs
            .borrow()
            .iter()
            .find(|a| &*a.name.local == name)
            .map(|a| a.value.to_string()),
        _ => None,
    }
}

fn is_block(tag: &str) -> bool {
    BLOCKS.contains(&tag)
}

/// What an element's `style` attribute says, of what Markdown can show.
#[derive(Default)]
pub(crate) struct Css {
    bold: Option<bool>,
    italic: Option<bool>,
    strike: bool,
    mono: Option<bool>,
    pub(crate) hidden: bool,
    pre: bool,
    /// Word's list paragraph, and its level (from 1).
    mso_level: Option<usize>,
    /// Word's list marker, drawn by Word, written by Markdown.
    pub(crate) mso_ignore: bool,
    align: Option<Align>,
}

pub(crate) fn css(node: &Node) -> Css {
    let mut c = Css::default();
    let Some(style) = attr(node, "style") else {
        return c;
    };
    for decl in style.split(';') {
        let Some((prop, value)) = decl.split_once(':') else {
            continue;
        };
        let prop = prop.trim().to_ascii_lowercase();
        let value = value.trim().to_ascii_lowercase();
        let value = value.trim_end_matches("!important").trim();
        match prop.as_str() {
            "font-weight" => {
                c.bold = match value {
                    "bold" | "bolder" => Some(true),
                    "normal" | "lighter" => Some(false),
                    n => n.parse::<u32>().ok().map(|w| w >= 600),
                }
            }
            "font-style" => c.italic = Some(value == "italic" || value == "oblique"),
            "text-decoration" | "text-decoration-line" => {
                c.strike |= value.contains("line-through");
            }
            "font-family" => c.mono = Some(is_mono(value)),
            "font" => {
                if value.contains("bold") {
                    c.bold = Some(true);
                }
                if value.contains("italic") {
                    c.italic = Some(true);
                }
            }
            "display" => c.hidden |= value == "none",
            "visibility" => c.hidden |= value == "hidden",
            "white-space" => c.pre |= value.starts_with("pre"),
            "mso-list" => {
                if value == "ignore" {
                    c.mso_ignore = true;
                } else if let Some(l) = value
                    .split_whitespace()
                    .find_map(|w| w.strip_prefix("level"))
                {
                    c.mso_level = l.parse().ok().filter(|&n| (1..=9).contains(&n));
                }
            }
            "text-align" => {
                c.align = match value {
                    "left" | "start" => Some(Align::Left),
                    "center" => Some(Align::Center),
                    "right" | "end" => Some(Align::Right),
                    _ => None,
                }
            }
            _ => {}
        }
    }
    c
}

fn is_mono(family: &str) -> bool {
    [
        "mono",
        "courier",
        "consolas",
        "menlo",
        "monaco",
        "source code",
        "inconsolata",
        "fira code",
        "lucida console",
        "lucida sans typewriter",
    ]
    .iter()
    .any(|f| family.contains(f))
}

/// Flow content being gathered: blocks, the paragraph in progress, and
/// Word list paragraphs not yet made into a list.
#[derive(Default)]
struct Flow {
    blocks: Vec<Block>,
    inline: Inlines,
    /// A list item's checkbox, when one came before any content.
    task: Option<bool>,
    word: Vec<WordItem>,
}

/// One of Word's list paragraphs.
struct WordItem {
    level: usize,
    ordered: bool,
    start: u64,
    content: Vec<Inline>,
}

impl Flow {
    /// End the paragraph in progress.
    fn flush(&mut self) {
        let inl = std::mem::take(&mut self.inline);
        if self.blocks.is_empty() && self.task.is_none() && self.word.is_empty() {
            self.task = inl.checkbox;
        }
        if !inl.is_empty() {
            self.push(Block::Para(inl.finish()));
        }
    }

    /// Add a block after what came before. A list right after a list of
    /// its kind continues it, as Markdown would read it anyway.
    fn push(&mut self, b: Block) {
        self.flush_word();
        self.push_raw(b);
    }

    fn push_raw(&mut self, b: Block) {
        if let (Some(Block::List(prev)), Block::List(next)) = (self.blocks.last_mut(), &b) {
            if prev.ordered == next.ordered {
                if let Block::List(next) = b {
                    prev.items.extend(next.items);
                }
                return;
            }
        }
        self.blocks.push(b);
    }

    fn flush_word(&mut self) {
        if self.word.is_empty() {
            return;
        }
        let items = std::mem::take(&mut self.word);
        for b in word_lists(&items) {
            self.push_raw(b);
        }
    }

    fn finish(mut self) -> Vec<Block> {
        self.flush();
        self.flush_word();
        self.blocks
    }
}

/// Word's list paragraphs as nested lists: a deeper paragraph belongs to
/// the item before it.
fn word_lists(items: &[WordItem]) -> Vec<Block> {
    let Some(base) = items.iter().map(|i| i.level).min() else {
        return vec![];
    };
    let mut f = Flow::default();
    let mut i = 0;
    while let Some(it) = items.get(i) {
        let mut j = i + 1;
        while items.get(j).is_some_and(|n| n.level > base) {
            j += 1;
        }
        let mut blocks = vec![];
        if !it.content.is_empty() {
            blocks.push(Block::Para(it.content.clone()));
        }
        blocks.extend(word_lists(items.get(i + 1..j).unwrap_or_default()));
        f.push_raw(Block::List(List {
            ordered: it.ordered,
            start: it.start,
            items: vec![Item { task: None, blocks }],
        }));
        i = j;
    }
    f.blocks
}

pub(crate) struct Walker {
    /// Elements holding a block-level element: walked as flow even where
    /// inline (by address; the tree outlives the walker).
    holds_block: HashSet<usize>,
}

fn key(node: &Handle) -> usize {
    std::rc::Rc::as_ptr(node) as usize
}

impl Walker {
    pub fn new(root: &Handle) -> Self {
        let mut w = Self {
            holds_block: HashSet::new(),
        };
        w.mark_blocks(root, 0);
        w
    }

    /// Mark every element under `node` (and `node`) that holds a block.
    /// True if `node` is or holds one.
    fn mark_blocks(&mut self, node: &Handle, depth: usize) -> bool {
        let t = tag(node);
        if t.is_some_and(|t| SKIPPED.contains(&t)) || depth > MAX_DEPTH {
            return false;
        }
        let mut holds = false;
        for c in node.children.borrow().iter() {
            holds |= self.mark_blocks(c, depth + 1);
        }
        if holds {
            self.holds_block.insert(key(node));
        }
        holds || t.is_some_and(is_block)
    }

    fn holds_block(&self, node: &Handle) -> bool {
        self.holds_block.contains(&key(node))
    }

    /// The Markdown blocks of the document under `root`.
    pub fn blocks(&self, root: &Handle) -> Vec<Block> {
        let mut f = Flow::default();
        self.flow_children(root, Style::default(), &mut f, 0);
        f.finish()
    }

    fn flow_children(&self, node: &Handle, style: Style, f: &mut Flow, depth: usize) {
        for c in node.children.borrow().iter() {
            match &c.data {
                NodeData::Text { contents } => f.inline.text(&contents.borrow(), style),
                NodeData::Element { .. } => self.flow_element(c, style, f, depth + 1),
                NodeData::Document => self.flow_children(c, style, f, depth + 1),
                _ => {}
            }
        }
    }

    /// Handle what every element is checked for first: skipped, hidden or
    /// too deep. True if `el` is dealt with.
    fn special(
        &self,
        el: &Handle,
        t: &str,
        c: &Css,
        style: Style,
        inl: &mut Inlines,
        depth: usize,
    ) -> bool {
        if t == "input" {
            let checkbox = attr(el, "type").is_some_and(|v| v.eq_ignore_ascii_case("checkbox"));
            if checkbox {
                inl.checkbox(attr(el, "checked").is_some());
            }
            return true;
        }
        if SKIPPED.contains(&t) || c.hidden || c.mso_ignore || attr(el, "hidden").is_some() {
            return true;
        }
        if depth > MAX_DEPTH {
            inl.text(&text_content(el), style);
            return true;
        }
        false
    }

    fn flow_element(&self, el: &Handle, parent: Style, f: &mut Flow, depth: usize) {
        let Some(t) = tag(el) else { return };
        let c = css(el);
        if self.special(el, t, &c, parent, &mut f.inline, depth) {
            return;
        }
        let style = style_of(t, &c, parent);
        match t {
            "br" => f.inline.line_break(),
            "img" => image(el, &mut f.inline),
            "hr" => {
                f.flush();
                f.push(Block::Rule);
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                f.flush();
                let level = t.get(1..).and_then(|n| n.parse().ok()).unwrap_or(1);
                // Headings are bold already.
                let style = Style {
                    bold: false,
                    ..style
                };
                let mut inl = Inlines::default();
                self.inline_children(el, style, &mut inl, depth);
                if !inl.is_empty() {
                    f.push(Block::Heading(level, inl.finish()));
                }
            }
            "pre" | "listing" | "xmp" | "plaintext" => {
                f.flush();
                self.code_block(el, f);
            }
            "blockquote" => {
                f.flush();
                let mut inner = Flow::default();
                self.flow_children(el, style, &mut inner, depth);
                let blocks = inner.finish();
                if !blocks.is_empty() {
                    f.push(Block::Quote(blocks));
                }
            }
            "ul" | "ol" | "menu" | "dir" => {
                f.flush();
                let list = self.list(el, t == "ol", style, depth);
                if !list.items.is_empty() {
                    f.push(Block::List(list));
                }
            }
            "li" => {
                // An item outside a list: copied from the middle of one.
                f.flush();
                let item = self.item(el, style, depth);
                f.push(Block::List(List {
                    ordered: false,
                    start: 1,
                    items: vec![item],
                }));
            }
            "table" => {
                f.flush();
                self.table(el, style, f, depth);
            }
            "p" if c.mso_level.is_some() => self.word_item(el, &c, style, f, depth),
            _ if is_block(t) => {
                f.flush();
                if c.pre && c.mono == Some(true) {
                    self.code_block(el, f);
                } else {
                    self.flow_children(el, style, f, depth);
                    f.flush();
                }
            }
            // An inline element holding a block passes through.
            _ if self.holds_block(el) => self.flow_children(el, style, f, depth),
            _ => self.inline_element(el, t, style, &mut f.inline, depth),
        }
    }

    fn inline_children(&self, node: &Handle, style: Style, inl: &mut Inlines, depth: usize) {
        for c in node.children.borrow().iter() {
            match &c.data {
                NodeData::Text { contents } => inl.text(&contents.borrow(), style),
                NodeData::Element { .. } => {
                    let Some(t) = tag(c) else { continue };
                    let css = css(c);
                    if self.special(c, t, &css, style, inl, depth + 1) {
                        continue;
                    }
                    let st = style_of(t, &css, style);
                    self.inline_element(c, t, st, inl, depth + 1);
                }
                _ => {}
            }
        }
    }

    /// An element in inline content, `style` its own.
    fn inline_element(&self, el: &Handle, t: &str, style: Style, inl: &mut Inlines, depth: usize) {
        match t {
            "br" => inl.line_break(),
            "img" => image(el, inl),
            "a" => match attr(el, "href").and_then(|h| usable_href(&h)) {
                Some(href) => {
                    let mut content = Inlines::default();
                    self.inline_children(el, style, &mut content, depth);
                    inl.link(href, attr(el, "title").unwrap_or_default(), content);
                }
                None => self.inline_children(el, style, inl, depth),
            },
            "sup" | "sub" => {
                let mut content = Inlines::default();
                self.inline_children(el, style, &mut content, depth);
                let (open, close) = if t == "sup" {
                    ("<sup>", "</sup>")
                } else {
                    ("<sub>", "</sub>")
                };
                inl.tag(open, close, content);
            }
            "pre" | "listing" | "xmp" | "plaintext" => {
                inl.boundary();
                let code = Style {
                    code: true,
                    ..style
                };
                inl.text(&pre_text(el), code);
                inl.boundary();
            }
            _ if is_block(t) => {
                inl.boundary();
                self.inline_children(el, style, inl, depth);
                inl.boundary();
            }
            _ => self.inline_children(el, style, inl, depth),
        }
    }

    fn code_block(&self, el: &Handle, f: &mut Flow) {
        let text = pre_text(el);
        let text = text.trim_end_matches('\n');
        if text.trim().is_empty() {
            return;
        }
        f.push(Block::Code {
            lang: language(el),
            text: text.to_string(),
        });
    }

    fn list(&self, el: &Handle, ordered: bool, style: Style, depth: usize) -> List {
        if depth > MAX_DEPTH {
            // Lists nested right inside lists, too deep to walk: the text.
            let mut inl = Inlines::default();
            inl.text(&text_content(el), style);
            let blocks = if inl.is_empty() {
                vec![]
            } else {
                vec![Block::Para(inl.finish())]
            };
            return List {
                ordered,
                start: 1,
                items: vec![Item { task: None, blocks }],
            };
        }
        let start = attr(el, "start")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(1)
            .min(999_999_999);
        let mut items: Vec<Item> = vec![];
        for c in el.children.borrow().iter() {
            match &c.data {
                NodeData::Text { contents } => {
                    let text = contents.borrow();
                    if text.chars().all(is_ws) {
                        continue;
                    }
                    let mut inl = Inlines::default();
                    inl.text(&text, style);
                    items.push(Item {
                        task: None,
                        blocks: vec![Block::Para(inl.finish())],
                    });
                }
                NodeData::Element { .. } => {
                    let Some(t) = tag(c) else { continue };
                    let css = css(c);
                    if SKIPPED.contains(&t) || css.hidden {
                        continue;
                    }
                    let st = style_of(t, &css, style);
                    if matches!(t, "ul" | "ol" | "menu" | "dir") {
                        // A list right inside a list (Google Docs nests so):
                        // the item before it holds it.
                        let nested = self.list(c, t == "ol", st, depth + 1);
                        if nested.items.is_empty() {
                            continue;
                        }
                        match items.last_mut() {
                            Some(last) => {
                                let mut f = Flow {
                                    blocks: std::mem::take(&mut last.blocks),
                                    ..Flow::default()
                                };
                                f.push(Block::List(nested));
                                last.blocks = f.blocks;
                            }
                            None => items.push(Item {
                                task: None,
                                blocks: vec![Block::List(nested)],
                            }),
                        }
                    } else {
                        items.push(self.item(c, st, depth + 1));
                    }
                }
                _ => {}
            }
        }
        List {
            ordered,
            start,
            items,
        }
    }

    fn item(&self, el: &Handle, style: Style, depth: usize) -> Item {
        let mut f = Flow::default();
        self.flow_children(el, style, &mut f, depth);
        // Google Docs' checklists.
        let aria = (attr(el, "role").as_deref() == Some("checkbox"))
            .then(|| attr(el, "aria-checked").is_some_and(|v| v == "true"));
        f.flush();
        let task = aria.or(f.task);
        Item {
            task,
            blocks: f.finish(),
        }
    }

    fn word_item(&self, el: &Handle, c: &Css, style: Style, f: &mut Flow, depth: usize) {
        if !f.inline.is_empty() {
            f.flush();
        }
        let marker = word_marker(el);
        // `1.`, `a)`, `(iv)` number the items; `·`, `o`, `§` are bullets.
        let first = marker.trim_end_matches(['.', ')']).trim_start_matches('(');
        let ordered = first.len() < marker.len()
            && !first.is_empty()
            && first.chars().all(char::is_alphanumeric);
        let start = first.parse().unwrap_or(1).min(999_999_999);
        let mut inl = Inlines::default();
        self.inline_children(el, style, &mut inl, depth);
        f.word.push(WordItem {
            level: c.mso_level.unwrap_or(1),
            ordered,
            start,
            content: inl.finish(),
        });
    }

    fn table(&self, el: &Handle, style: Style, f: &mut Flow, depth: usize) {
        let mut rows: Vec<Vec<Handle>> = vec![];
        let mut captions = vec![];
        collect_rows(el, &mut rows, &mut captions, 0);
        let cells: usize = rows.iter().map(Vec::len).sum();
        // A table for layout (one cell, or tables in it): its content.
        let layout = cells == 1 || rows.iter().flatten().any(|c| has_descendant(c, "table"));
        for cap in &captions {
            let mut inl = Inlines::default();
            self.inline_children(cap, style, &mut inl, depth);
            if !inl.is_empty() {
                f.push(Block::Para(inl.finish()));
            }
        }
        if layout {
            for c in rows.iter().flatten() {
                self.flow_children(c, style, f, depth + 1);
                f.flush();
            }
            return;
        }
        let mut grid: Vec<Vec<String>> = vec![];
        let mut aligns = vec![];
        // Rows still to cover, by column, of cells spanning rows.
        let mut carry: Vec<usize> = vec![];
        for (r, row) in rows.iter().enumerate() {
            let mut out: Vec<String> = vec![];
            let mut col = 0;
            for cell in row {
                skip_carried(&mut carry, &mut out, &mut col);
                let span = |a: &str| {
                    attr(cell, a)
                        .and_then(|v| v.trim().parse::<usize>().ok())
                        .unwrap_or(1)
                        .clamp(1, MAX_SPAN)
                };
                let (cols, rows_down) = (span("colspan"), span("rowspan"));
                let mut inl = Inlines::default();
                let st = style_of(tag(cell).unwrap_or("td"), &css(cell), style);
                self.inline_children(cell, st, &mut inl, depth + 1);
                if r == 0 {
                    let c = css(cell);
                    let a = c.align.or_else(|| {
                        match attr(cell, "align")?.to_ascii_lowercase().as_str() {
                            "left" => Some(Align::Left),
                            "center" => Some(Align::Center),
                            "right" => Some(Align::Right),
                            _ => None,
                        }
                    });
                    aligns.push(a.unwrap_or(Align::None));
                    aligns.extend(std::iter::repeat_n(Align::None, cols - 1));
                }
                out.push(inline::write(&inl.finish(), Context::Cell));
                out.extend(std::iter::repeat_n(String::new(), cols - 1));
                for k in col..col + cols {
                    if carry.len() <= k {
                        carry.resize(k + 1, 0);
                    }
                    if let Some(n) = carry.get_mut(k) {
                        *n = rows_down - 1;
                    }
                }
                col += cols;
                if col >= MAX_SPAN {
                    break;
                }
            }
            skip_carried(&mut carry, &mut out, &mut col);
            // A short row ends before columns still spanned from above:
            // this row counts for them too.
            for n in carry.iter_mut().skip(col) {
                *n = n.saturating_sub(1);
            }
            out.truncate(MAX_SPAN);
            grid.push(out);
        }
        if grid.iter().flatten().all(|c| c.trim().is_empty()) {
            return;
        }
        if too_big(&grid) {
            for c in rows.iter().flatten() {
                self.flow_children(c, style, f, depth + 1);
                f.flush();
            }
            return;
        }
        f.push(Block::Table { rows: grid, aligns });
    }
}

/// Past `MAX_CELLS`, or `MAX_TABLE_TEXT` once padded.
fn too_big(grid: &[Vec<String>]) -> bool {
    let cols = grid.iter().map(Vec::len).max().unwrap_or(0);
    if grid.len().saturating_mul(cols) > MAX_CELLS {
        return true;
    }
    let row: usize = (0..cols)
        .map(|c| {
            let widest = grid.iter().filter_map(|r| r.get(c)).map(String::len);
            widest.max().unwrap_or(0) + 3
        })
        .sum();
    grid.len().saturating_mul(row) > MAX_TABLE_TEXT
}

/// Empty cells where cells of rows above still span, from `col` on.
fn skip_carried(carry: &mut [usize], out: &mut Vec<String>, col: &mut usize) {
    while let Some(n) = carry.get_mut(*col).filter(|n| **n > 0) {
        *n -= 1;
        out.push(String::new());
        *col += 1;
    }
}

/// The emphasis of element `t` with `css`, inside `parent`'s.
fn style_of(t: &str, c: &Css, parent: Style) -> Style {
    let mut s = parent;
    match t {
        "b" | "strong" => s.bold = true,
        "i" | "em" | "cite" | "dfn" | "var" => s.italic = true,
        "s" | "strike" | "del" => s.strike = true,
        "code" | "kbd" | "samp" | "tt" => s.code = true,
        _ => {}
    }
    if let Some(b) = c.bold {
        s.bold = b;
    }
    if let Some(i) = c.italic {
        s.italic = i;
    }
    s.strike |= c.strike;
    if let Some(m) = c.mono {
        s.code = m || matches!(t, "code" | "kbd" | "samp" | "tt");
    }
    s
}

/// An `<img>`: an image, or its alt text when its address is not one a
/// Document can hold (inline `data:` images would bury the text).
fn image(el: &Handle, inl: &mut Inlines) {
    let src = attr(el, "src")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| attr(el, "data-src"))
        .unwrap_or_default();
    let alt = attr(el, "alt").unwrap_or_default();
    let alt: String = alt
        .split(is_ws)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let src = src.trim();
    if src.is_empty() || scheme(src).as_deref() == Some("data") {
        if !alt.is_empty() {
            inl.text(&alt, Style::default());
        }
        return;
    }
    inl.image(src.to_string(), alt, attr(el, "title").unwrap_or_default());
}

/// A link's address, unless it is a script, inline data, or a fragment of
/// the page it was copied from.
fn usable_href(href: &str) -> Option<String> {
    let h = href.trim();
    if h.is_empty()
        || h.starts_with('#')
        || matches!(
            scheme(h).as_deref(),
            Some("javascript" | "vbscript" | "data")
        )
    {
        return None;
    }
    Some(h.to_string())
}

/// An address's scheme, lowercase, as a browser reads it: white space and
/// control characters in it are dropped (`java\nscript:` is `javascript:`),
/// as the Markdown destination drops them.
fn scheme(url: &str) -> Option<String> {
    let (scheme, _) = url.split_once(':')?;
    Some(
        scheme
            .chars()
            .filter(|c| !c.is_whitespace() && !c.is_control())
            .collect::<String>()
            .to_ascii_lowercase(),
    )
}

/// The table's rows (their cells) and captions, through its sections.
fn collect_rows(
    el: &Handle,
    rows: &mut Vec<Vec<Handle>>,
    captions: &mut Vec<Handle>,
    depth: usize,
) {
    if depth > 3 {
        return;
    }
    for c in el.children.borrow().iter() {
        match tag(c) {
            Some("tr") => rows.push(
                c.children
                    .borrow()
                    .iter()
                    .filter(|x| matches!(tag(x), Some("td" | "th")))
                    .cloned()
                    .collect(),
            ),
            Some("thead" | "tbody" | "tfoot") => collect_rows(c, rows, captions, depth + 1),
            Some("caption") => captions.push(c.clone()),
            _ => {}
        }
    }
    rows.retain(|r| !r.is_empty());
}

fn has_descendant(node: &Handle, name: &str) -> bool {
    let mut stack = vec![node.clone()];
    while let Some(n) = stack.pop() {
        for c in n.children.borrow().iter() {
            if tag(c) == Some(name) {
                return true;
            }
            stack.push(c.clone());
        }
    }
    false
}

/// All the text under `node`, without walking it recursively.
fn text_content(node: &Handle) -> String {
    let mut out = String::new();
    let mut stack = vec![node.clone()];
    while let Some(n) = stack.pop() {
        if let NodeData::Text { contents } = &n.data {
            out.push_str(&contents.borrow());
        }
        if tag(&n).is_some_and(|t| SKIPPED.contains(&t)) {
            continue;
        }
        stack.extend(n.children.borrow().iter().rev().cloned());
    }
    out
}

/// A code block's text as the browser lays it out: whitespace as it is,
/// a line per `<br>` and per block (a code editor copies a `<div>` per
/// line). No-break spaces are spaces.
fn pre_text(node: &Handle) -> String {
    enum Step {
        Enter(Handle),
        Leave(bool),
    }
    let newline = |out: &mut String| {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
    };
    let mut out = String::new();
    let mut stack = vec![];
    for c in node.children.borrow().iter().rev() {
        stack.push(Step::Enter(c.clone()));
    }
    while let Some(step) = stack.pop() {
        match step {
            Step::Leave(block) => {
                if block {
                    newline(&mut out);
                }
            }
            Step::Enter(n) => match &n.data {
                NodeData::Text { contents } => {
                    out.push_str(&contents.borrow().replace('\u{a0}', " "))
                }
                NodeData::Element { .. } => {
                    let t = tag(&n).unwrap_or_default();
                    if t == "br" {
                        out.push('\n');
                        continue;
                    }
                    if SKIPPED.contains(&t) || css(&n).hidden {
                        continue;
                    }
                    let block = is_block(t);
                    if block {
                        newline(&mut out);
                    }
                    stack.push(Step::Leave(block));
                    for c in n.children.borrow().iter().rev() {
                        stack.push(Step::Enter(c.clone()));
                    }
                }
                _ => {}
            },
        }
    }
    // `&#13;` is a carriage return the parser keeps: a line break.
    out.replace("\r\n", "\n").replace('\r', "\n")
}

/// A code block's language, from the classes and attributes highlighters
/// and sites put on it, its `<code>` or the element around it.
fn language(pre: &Handle) -> String {
    let mut nodes = vec![pre.clone()];
    if let Some(code) = pre
        .children
        .borrow()
        .iter()
        .find(|c| tag(c) == Some("code"))
    {
        nodes.push(code.clone());
    }
    let own = nodes.len();
    let parent = pre.parent.take();
    if let Some(p) = parent.as_ref().and_then(std::rc::Weak::upgrade) {
        nodes.push(p);
    }
    pre.parent.set(parent);
    for (i, n) in nodes.iter().enumerate() {
        // `lang` names a code's language on the `<pre>` or `<code>`
        // (some highlighters put it there); around them it names the
        // page's natural language (`<body lang="en">`).
        let names: &[&str] = if i < own {
            &["data-lang", "data-language", "lang"]
        } else {
            &["data-lang", "data-language"]
        };
        for &a in names {
            if let Some(l) = attr(n, a).and_then(|v| clean_lang(&v)) {
                return l;
            }
        }
        let class = attr(n, "class").unwrap_or_default();
        let classes: Vec<&str> = class.split_whitespace().collect();
        for (i, c) in classes.iter().enumerate() {
            let l = c
                .strip_prefix("language-")
                .or_else(|| c.strip_prefix("lang-"))
                .or_else(|| c.strip_prefix("highlight-source-"))
                .or_else(|| c.strip_prefix("brush:"))
                // Pandoc: `sourceCode python`.
                .or_else(|| {
                    (*c == "sourceCode")
                        .then(|| classes.get(i + 1).copied())
                        .flatten()
                });
            if let Some(l) = l.and_then(clean_lang) {
                return l;
            }
        }
    }
    String::new()
}

/// A language name fit for a fence's info string.
fn clean_lang(l: &str) -> Option<String> {
    let l = l.trim().trim_end_matches(';');
    let ok = !l.is_empty()
        && l.len() <= 32
        && l.chars()
            .all(|c| c.is_ascii_alphanumeric() || "+#._-".contains(c));
    ok.then(|| l.to_string())
}

/// The marker Word draws for a list paragraph (`1.`, `a)`, `·`), from its
/// `mso-list: Ignore` span.
fn word_marker(el: &Handle) -> String {
    let mut stack = vec![el.clone()];
    while let Some(n) = stack.pop() {
        if tag(&n).is_some() && css(&n).mso_ignore {
            let t = text_content(&n);
            return t
                .split(is_ws)
                .find(|w| !w.is_empty())
                .unwrap_or_default()
                .to_string();
        }
        stack.extend(n.children.borrow().iter().rev().cloned());
    }
    String::new()
}
