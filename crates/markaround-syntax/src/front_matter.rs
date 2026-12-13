//! Front Matter: a YAML (`---` … `---` or `...`) or TOML (`+++` … `+++`)
//! block at the very start of a Document, or right after its BOM.
//!
//! The text looked at is a Document's, as the Buffer holds it: a file's
//! BOM is already set aside. A U+FEFF still at its start (a file that
//! begins with two) is a character, so no Front Matter follows it.
//!
//! pulldown-cmark reads these as metadata blocks, but with its options on
//! it also takes a `---` block after any blank line anywhere in the
//! Document. So the Dialect parse runs without them, and Front Matter is
//! found here, at the start only; the rest of the Document is parsed on
//! its own, after it. pulldown-cmark still decides (ADR-0003): a candidate
//! found by a line scan is confirmed by parsing just that prefix with the
//! metadata options on, so the cost is the Front Matter's length.

use crate::{kind_of, BlockKind};
use pulldown_cmark::{Event, MetadataBlockKind, Options, Parser};
use std::ops::Range;

/// The language of a Document's Front Matter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FrontMatterKind {
    /// Between `---` lines (the closing one may be `...`).
    Yaml,
    /// Between `+++` lines.
    Toml,
}

impl FrontMatterKind {
    /// The name drawn on its badge and given to assistive technology.
    pub fn name(self) -> &'static str {
        match self {
            FrontMatterKind::Yaml => "YAML",
            FrontMatterKind::Toml => "TOML",
        }
    }
}

impl From<MetadataBlockKind> for FrontMatterKind {
    fn from(k: MetadataBlockKind) -> Self {
        match k {
            MetadataBlockKind::YamlStyle => FrontMatterKind::Yaml,
            MetadataBlockKind::PlusesStyle => FrontMatterKind::Toml,
        }
    }
}

/// Where a Document's Front Matter is. Offsets are the Document's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontMatter {
    pub kind: FrontMatterKind,
    /// From the Document's start to the end of the
    /// closing fence's line, its line break included.
    pub range: Range<usize>,
    /// The opening fence's line, up to its first line break (`\r` or
    /// `\n`): a mark never spans one.
    pub open: Range<usize>,
    /// The closing fence's line, without its line break.
    pub close: Range<usize>,
}

/// The options that make pulldown-cmark read Front Matter. Never part of
/// [`dialect_options`](crate::dialect_options).
fn metadata_options() -> Options {
    crate::dialect_options()
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS
}

/// The start of the line after the one at `from`.
fn next_line(bytes: &[u8], from: usize) -> usize {
    bytes
        .get(from..)
        .and_then(|rest| rest.iter().position(|&b| b == b'\n'))
        .map_or(bytes.len(), |p| from + p + 1)
}

/// The fence character, if `line` (its line break included) opens Front
/// Matter: exactly three `-` or `+`, then only whitespace.
fn opener(line: &[u8]) -> Option<u8> {
    let c = *line.first()?;
    if !matches!(c, b'-' | b'+') {
        return None;
    }
    let n = line.iter().take_while(|&&b| b == c).count();
    let rest = line.get(n..).unwrap_or_default();
    (n == 3 && rest.iter().all(u8::is_ascii_whitespace)).then_some(c)
}

/// Whether `first_line`, a Document's first line (its line break
/// optional), opens Front Matter: a cheap test that Front Matter may be
/// there, for a caller that decides whether to keep a block index.
pub fn opens(first_line: &[u8]) -> bool {
    opener(first_line).is_some()
}

/// The length of the closing fence (trailing spaces included) that `rest`,
/// from a line start, begins with: three fence characters (or `...` for
/// YAML), then only spaces to the line's end.
pub(crate) fn closer(rest: &[u8], c: u8) -> Option<usize> {
    let run = |ch: u8| rest.iter().take_while(|&&b| b == ch).count();
    if run(c) != 3 && !(c == b'-' && run(b'.') == 3) {
        return None;
    }
    let spaces = rest
        .get(3..)
        .unwrap_or_default()
        .iter()
        .take_while(|&&b| b == b' ')
        .count();
    match rest.get(3 + spaces) {
        None | Some(b'\n' | b'\r') => Some(3 + spaces),
        _ => None,
    }
}

/// A blank line: only whitespace up to its line break or the end.
fn blank(rest: &[u8]) -> bool {
    rest.iter()
        .take_while(|&&b| b != b'\n' && b != b'\r')
        .all(|&b| b == b' ' || b == b'\t')
}

/// The Front Matter `text`, a Document, starts with, if any.
pub fn front_matter(text: &str) -> Option<FrontMatter> {
    let bytes = text.as_bytes();
    let first_end = next_line(bytes, 0);
    let c = opener(bytes.get(..first_end)?)?;
    // The first line inside can be neither blank nor the closing fence.
    let mut at = first_end;
    let first = bytes.get(at..).filter(|r| !r.is_empty())?;
    if blank(first) || closer(first, c).is_some() {
        return None;
    }
    let close = loop {
        at = next_line(bytes, at);
        let rest = bytes.get(at..).filter(|r| !r.is_empty())?;
        if let Some(n) = closer(rest, c) {
            break at..at + n;
        }
    };
    let eol = match bytes.get(close.end..) {
        Some([b'\r', b'\n', ..]) => 2,
        Some([b'\n' | b'\r', ..]) => 1,
        _ => 0,
    };
    let end = close.end + eol;
    // pulldown-cmark has the last word, reading just this prefix.
    let prefix = text.get(..end)?;
    let (ev, r) = Parser::new_ext(prefix, metadata_options())
        .into_offset_iter()
        .next()?;
    let Event::Start(tag) = ev else { return None };
    let BlockKind::FrontMatter(kind) = kind_of(&tag) else {
        return None;
    };
    // It must agree on where the block ends too, or the scan is wrong.
    if r != (0..close.end) || (kind == FrontMatterKind::Toml) != (c == b'+') {
        return None;
    }
    // The opening fence's line ends at its first line break: a bare `\r`
    // (whitespace to the fence) ends a line too, and no mark spans one.
    let open_end = bytes
        .iter()
        .take(first_end)
        .position(|&b| b == b'\n' || b == b'\r')
        .unwrap_or(first_end);
    Some(FrontMatter {
        kind,
        range: 0..end,
        open: 0..open_end,
        close,
    })
}

/// Whether some edit below its second line could make the Document that
/// `head` begins start with Front Matter (or move its end): its first line
/// opens Front Matter and its second could be the first line inside.
/// `complete` says `head` is the whole Document. Unsure, it says yes.
pub(crate) fn may_open(head: &[u8], complete: bool) -> bool {
    let bytes = head;
    let first_end = next_line(bytes, 0);
    if first_end == bytes.len() && !bytes.ends_with(b"\n") {
        // The first line is all there is in sight.
        return !complete
            && bytes
                .iter()
                .all(|&b| matches!(b, b'-' | b'+') || b.is_ascii_whitespace());
    }
    let Some(c) = bytes.get(..first_end).and_then(opener) else {
        return false;
    };
    let second = bytes.get(first_end..).unwrap_or_default();
    if second.is_empty() {
        return !complete;
    }
    let seen_whole = second.contains(&b'\n') || complete;
    if seen_whole {
        !blank(second) && closer(second, c).is_none()
    } else {
        // Cut short: it may still be blank or a fence only if all of it
        // so far could be.
        true
    }
}

/// The fence character `head`, a Document's start, opens Front Matter
/// with, and where its third line starts: the lines before it are the
/// opening fence and the first line inside. `None` if the first line does
/// not open Front Matter or `head` ends before the third line.
pub(crate) fn opening(head: &[u8]) -> Option<(u8, usize)> {
    let bytes = head;
    let first_end = next_line(bytes, 0);
    let c = opener(bytes.get(..first_end)?)?;
    let second = bytes.get(first_end..)?;
    let p = second.iter().position(|&b| b == b'\n')?;
    Some((c, first_end + p + 1))
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn fm(t: &str) -> Option<(FrontMatterKind, &str)> {
        front_matter(t).map(|f| (f.kind, &t[f.range]))
    }

    #[test]
    fn yaml_and_toml_at_the_start() {
        let t = "---\nname: x\n---\n# Title\n";
        let f = front_matter(t).unwrap();
        assert_eq!(f.kind, FrontMatterKind::Yaml);
        assert_eq!(&t[f.range.clone()], "---\nname: x\n---\n");
        assert_eq!(&t[f.open.clone()], "---");
        assert_eq!(&t[f.close.clone()], "---");
        assert_eq!(
            fm("+++\ntitle = \"x\"\n+++\nbody\n"),
            Some((FrontMatterKind::Toml, "+++\ntitle = \"x\"\n+++\n"))
        );
        // The YAML closer may be `...`; at the end, with no line break.
        assert_eq!(
            fm("---\na: 1\n..."),
            Some((FrontMatterKind::Yaml, "---\na: 1\n..."))
        );
        // TOML does not close with `---` or `...`.
        assert_eq!(fm("+++\na = 1\n---\n...\n"), None);
    }

    #[test]
    fn not_after_a_bom_left_in_the_text() {
        // The Buffer sets a file's BOM aside, so Front Matter "right after
        // the BOM" starts its text. A U+FEFF left there is a second BOM in
        // the file, or a character: neither is the start.
        assert_eq!(fm("\u{FEFF}---\na: 1\n---\n"), None);
        assert_eq!(fm(" ---\na: 1\n---\n"), None);
        assert!(!may_open(b"\xEF\xBB\xBF---\na: 1\n", true));
    }

    #[test]
    fn crlf() {
        let t = "---\r\na: 1\r\n---\r\nbody\r\n";
        let f = front_matter(t).unwrap();
        assert_eq!(&t[f.range], "---\r\na: 1\r\n---\r\n");
        assert_eq!(&t[f.open], "---");
        assert_eq!(&t[f.close], "---");
    }

    #[test]
    fn the_closing_fence_ends_where_pulldown_cmark_ends_it() {
        // Found by the Neon review: only the start and kind were checked.
        for t in [
            "---\na: 1\n---  \nbody\n",
            "---\r\na: 1\r\n...   \r\n",
            "+++\na\n+++ ",
        ] {
            let f = front_matter(t).unwrap();
            let (_, r) = Parser::new_ext(t, metadata_options())
                .into_offset_iter()
                .next()
                .unwrap();
            assert_eq!(r, f.open.start..f.close.end, "{t:?}");
        }
    }

    #[test]
    fn the_opening_fence_stops_at_a_bare_cr() {
        // Found by the Neon review: the opening fence's mark spanned the
        // `\r`, a line break in the editor.
        let t = "---\r   \na: 1\n---\n";
        let f = front_matter(t).unwrap();
        assert_eq!(f.open, 0..3);
        assert_eq!(&t[f.close], "---");
    }

    #[test]
    fn not_front_matter() {
        for t in [
            // Only at the very start.
            "\n---\na: 1\n---\n",
            "para\n\n---\na: 1\n---\n",
            // The first line inside is blank, or the closer.
            "---\n\na: 1\n---\n",
            "---\n---\n",
            // Unterminated.
            "---\na: 1\n",
            "---\na: 1\n----\n",
            "---",
            "---\n",
            // Four dashes, or text after the fence.
            "----\na: 1\n----\n",
            "--- x\na: 1\n---\n",
            // The closer is indented.
            "---\na: 1\n ---\n",
        ] {
            assert_eq!(fm(t), None, "{t:?}");
        }
    }

    #[test]
    fn may_open_looks_at_two_lines() {
        assert!(may_open(b"---\na: 1\n", true));
        assert!(may_open(b"+++\nx", true));
        assert!(!may_open(b"---\n\nmore\n", true));
        assert!(!may_open(b"---\n---\n", true));
        assert!(!may_open(b"# t\n---\n", true));
        assert!(!may_open(b"---\n", true));
        assert!(may_open(b"---\n", false));
        assert!(may_open(b"---", false));
        assert!(!may_open(b"---", true));
        // Any whitespace `opener` takes, a form feed too.
        assert!(may_open(b"---\x0c", false));
        assert!(opener(b"---\x0c\n").is_some());
    }

    fn piece() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![
            "---", "+++", "...", "----", "a: 1", " ", "\n", "\r\n", "\r", "\t", "\u{FEFF}", "x",
            "-", "+", ".",
        ])
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(5000)
        ))]
        /// The scan agrees with pulldown-cmark reading the whole text with
        /// the metadata options on.
        #[test]
        fn agrees_with_pulldown_cmark(parts in prop::collection::vec(piece(), 1..16)) {
            let t: String = parts.concat();
            let expect = Parser::new_ext(&t, metadata_options())
                .into_offset_iter()
                .next()
                .and_then(|(ev, r)| match ev {
                    Event::Start(tag) if r.start == 0 => match kind_of(&tag) {
                        BlockKind::FrontMatter(k) => Some((k, r)),
                        _ => None,
                    },
                    _ => None,
                });
            let got = front_matter(&t);
            // The same kind, from the opening fence to the closing one.
            prop_assert_eq!(
                got.as_ref().map(|f| (f.kind, f.open.start..f.close.end)),
                expect,
                "{:?}",
                t
            );
            if let Some(f) = got {
                // What follows is a fresh line.
                prop_assert!(f.range.end == t.len() || matches!(t.as_bytes()[f.range.end - 1], b'\n' | b'\r'));
                // Whatever may change it, `may_open` says so.
                prop_assert!(may_open(t.as_bytes(), true));
            }
        }
    }
}
