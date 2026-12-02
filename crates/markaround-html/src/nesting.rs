//! A linear look at how deep HTML nests, before parsing it: the parser's
//! time grows with the square of the depth.

use crate::MAX_NESTING;

/// Elements a browser closes for itself (a new `<li>` ends the last one)
/// or that hold nothing: they do not nest.
const FLAT: &[&str] = &[
    "area", "base", "br", "col", "colgroup", "dd", "dt", "embed", "hr", "img", "input", "li",
    "link", "meta", "option", "optgroup", "p", "param", "rb", "rp", "rt", "source", "tbody", "td",
    "tfoot", "th", "thead", "tr", "track", "wbr",
];

/// Elements whose content is text up to their end tag.
const RAW: &[&str] = &[
    "script", "style", "textarea", "title", "xmp", "iframe", "noscript",
];

/// Formatting elements: closed out of order, the parser opens them again.
const FORMATTING: &[&str] = &[
    "a", "b", "big", "code", "em", "font", "i", "nobr", "s", "small", "strike", "strong", "tt", "u",
];

/// False if `html` may nest deeper than `MAX_NESTING` (elements in `FLAT`
/// aside). An end tag closes the open element of its name and those
/// inside it, as the parser does; one with no such element open closes
/// nothing, and formatting elements closed out of order stay open. So the
/// count is never shallower than the tree the parser builds.
pub(crate) fn nesting_ok(html: &str) -> bool {
    let b = html.as_bytes();
    let mut open: Vec<String> = vec![];
    let mut i = 0;
    while let Some(lt) = b.get(i..).and_then(|r| r.iter().position(|&c| c == b'<')) {
        i += lt + 1;
        if b.get(i..).is_some_and(|r| r.starts_with(b"!--")) {
            i = find(b, i, b"-->").map_or(b.len(), |e| e + 3);
            continue;
        }
        let close = b.get(i) == Some(&b'/');
        let start = i + usize::from(close);
        let len = b
            .get(start..)
            .unwrap_or_default()
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == b':' || **c == b'-')
            .count();
        if len == 0 || !b.get(start).is_some_and(u8::is_ascii_alphabetic) {
            continue;
        }
        let name = String::from_utf8_lossy(b.get(start..start + len).unwrap_or_default())
            .to_ascii_lowercase();
        if FLAT.contains(&name.as_str()) {
            continue;
        }
        if close {
            if let Some(at) = open.iter().rposition(|n| *n == name) {
                let inside: Vec<String> = open.drain(at..).skip(1).collect();
                open.extend(
                    inside
                        .into_iter()
                        .filter(|n| FORMATTING.contains(&n.as_str())),
                );
            }
            continue;
        }
        if RAW.contains(&name.as_str()) {
            let end = format!("</{name}");
            i = find_ci(b, start, end.as_bytes()).unwrap_or(b.len());
            continue;
        }
        open.push(name);
        if open.len() > MAX_NESTING {
            return false;
        }
    }
    true
}

fn find(b: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    b.get(from..)?
        .windows(pat.len())
        .position(|w| w == pat)
        .map(|p| p + from)
}

/// `find`, ignoring ASCII case.
fn find_ci(b: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    b.get(from..)?
        .windows(pat.len())
        .position(|w| w.eq_ignore_ascii_case(pat))
        .map(|p| p + from)
}
