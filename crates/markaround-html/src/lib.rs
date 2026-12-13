//! HTML-to-Markdown paste (PRD 4.6): the clipboard's HTML, copied from a
//! browser, word processor or code editor, as Markdown in the Dialect.
//!
//! What it writes: ATX headings, paragraphs, `**bold**`, `*italic*`,
//! `~~strikethrough~~`, code spans, links (`<url>` when the text is the
//! address), images, hard line breaks (`\` at the end of the line), `---`
//! rules, block quotes, fenced code blocks with their language when the
//! HTML names it, `-` and `1.` lists (nested, and task lists), and GFM
//! tables in the padded form a Structural Table Edit writes. `<sup>` and
//! `<sub>` stay inline HTML, which GitHub renders.
//!
//! What it drops: scripts, styles, `<head>`, hidden elements, form
//! controls, links into the page the HTML came from (`#fragment`) or to
//! scripts, and images inline as `data:` (their alt text stays). Text is
//! escaped so it reads back as the same characters (`inline.rs`).
//!
//! `shows` tells HTML that is one image and nothing else (a browser's Copy
//! Image, its `src` inline `data:` too) from HTML that shows more, for a
//! paste of the image beside it.
//!
//! The result is new text for the caret: nothing here sees the Document,
//! so nothing outside the paste can change (ADR-0002). This crate does not
//! depend on GPUI; the app reads the clipboard.

mod clipboard;
mod convert;
mod inline;
mod markdown;
mod nesting;
mod parse;
mod shows;

pub use clipboard::{cf_html, decode};
pub use shows::{shows, Shows};

/// The most HTML converted (bytes). Larger HTML is pasted as its plain
/// text: converting runs on the UI thread, at about 50 ms per MiB in a
/// release build.
pub const MAX_HTML: usize = 1 << 20;

/// The deepest element nesting converted. The parser takes time
/// quadratic in depth (20 000 levels: seconds); real clipboards nest a few
/// dozen deep. Deeper HTML is pasted as its plain text.
pub const MAX_NESTING: usize = 512;

/// Markdown converted from HTML.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Converted {
    /// Lines joined by the `eol` asked for, with none after the last.
    pub markdown: String,
    /// One paragraph: text to put at the caret. Otherwise blocks, to put on
    /// lines of their own.
    pub inline: bool,
}

/// `html` as Markdown, lines joined by `eol`. None when it is longer than
/// `MAX_HTML`, nests deeper than `MAX_NESTING`, or shows nothing Markdown
/// can hold.
pub fn to_markdown(html: &str, eol: &str) -> Option<Converted> {
    if html.len() > MAX_HTML || !nesting::nesting_ok(html) {
        return None;
    }
    let dom = parse::parse(html)?;
    let blocks = {
        let walker = convert::Walker::new(&dom.document);
        walker.blocks(&dom.document)
    };
    parse::dismantle(dom.document);
    if blocks.is_empty() {
        return None;
    }
    let inline = matches!(blocks.as_slice(), [markdown::Block::Para(_)]);
    let markdown = markdown::lines(&blocks).join(eol);
    Some(Converted { markdown, inline })
}

#[cfg(test)]
mod tests;
