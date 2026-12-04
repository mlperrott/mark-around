//! Agent Edits (PRD 4.9): exact-text replacements an Agent asks for, found
//! in a Document's text and turned into byte-range edits.
//!
//! `plan` decides everything: where each old text is, whether the edit is
//! allowed, and the exact bytes each match becomes. Applying the plan
//! (`Buffer::replace_all`) then changes only the matched bytes, so all
//! Untouched Text stays as it was (ADR-0002).
//!
//! Old text matches whatever the Document's line endings are: `\n` and
//! `\r\n` in it both match either in the text. A match never starts or
//! ends between the `\r` and `\n` of a CRLF. Line breaks in new text take
//! the Document's line ending.

use crate::LineEnding;
use std::borrow::Cow;
use std::fmt;
use std::ops::Range;

/// One replacement in an Agent Edit: `old` becomes `new`, where `old`
/// occurs exactly once, or at every occurrence with `all`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Replacement {
    pub old: String,
    pub new: String,
    pub all: bool,
}

/// One planned change: the byte range of the text as it is now, the text
/// it becomes, and which replacement asked for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Piece {
    pub range: Range<usize>,
    pub text: String,
    pub replacement: usize,
}

/// Why an Agent Edit was refused. Nothing was changed. `replacement` is
/// the index of the replacement at fault, in the order given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEditError {
    /// No replacements were given.
    Empty,
    /// The old text does not occur.
    NoMatch { replacement: usize },
    /// The old text occurs `count` times and `all` was not given.
    Ambiguous { replacement: usize, count: usize },
    /// The old text is empty, and the Document is not.
    EmptyOld { replacement: usize },
    /// The old text occurs only where it would split a `\r\n` in two.
    SplitsCrlf { replacement: usize },
    /// Two replacements' matches overlap.
    Overlap { first: usize, second: usize },
    /// The edit would start the Document with U+FEFF, which saving would
    /// write as a byte order mark the Document does not have.
    StartsWithBom,
    /// The Document is read-only (the reason given, as the app shows it).
    ReadOnly(String),
    /// A dialog is open on the Document (Save As, "Save changes?").
    DialogOpen,
}

impl fmt::Display for AgentEditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = |r: &usize| r + 1;
        match self {
            Self::Empty => write!(f, "no replacements given"),
            Self::NoMatch { replacement } => write!(
                f,
                "edit {}: old text not found in the Document",
                n(replacement)
            ),
            Self::Ambiguous { replacement, count } => write!(
                f,
                "edit {}: old text occurs {count} times; give more context to make it unique, or replace all",
                n(replacement)
            ),
            Self::EmptyOld { replacement } => write!(
                f,
                "edit {}: old text is empty, which is allowed only in an empty Document",
                n(replacement)
            ),
            Self::SplitsCrlf { replacement } => write!(
                f,
                "edit {}: old text matches only by splitting a \\r\\n line break",
                n(replacement)
            ),
            Self::Overlap { first, second } => write!(
                f,
                "edits {} and {} overlap",
                n(first),
                n(second)
            ),
            Self::StartsWithBom => write!(
                f,
                "the edit would start the Document with U+FEFF (a byte order mark)"
            ),
            Self::ReadOnly(why) => write!(f, "the Document is read-only: {why}"),
            Self::DialogOpen => write!(f, "a dialog is open on the Document; try again once it is closed"),
        }
    }
}

impl std::error::Error for AgentEditError {}

/// `text` with every `\r\n` as `\n`, and where each dropped `\r` was: the
/// offset, in the result, of the `\n` that followed it.
struct Folded<'a> {
    text: Cow<'a, str>,
    crs: Vec<usize>,
}

impl<'a> Folded<'a> {
    fn new(text: &'a str) -> Self {
        if !text.contains("\r\n") {
            return Self {
                text: Cow::Borrowed(text),
                crs: vec![],
            };
        }
        let mut out = String::with_capacity(text.len());
        let mut crs = vec![];
        let mut rest = text;
        while let Some(i) = rest.find("\r\n") {
            out.push_str(rest.get(..i).unwrap_or_default());
            crs.push(out.len());
            out.push('\n');
            rest = rest.get(i + 2..).unwrap_or_default();
        }
        out.push_str(rest);
        Self {
            text: Cow::Owned(out),
            crs,
        }
    }

    /// The offset in the original text of offset `p` in the folded one. A
    /// `\n` that was a `\r\n` starts at its `\r`, so no result is ever
    /// between the two.
    fn original(&self, p: usize) -> usize {
        p + self.crs.partition_point(|&c| c < p)
    }
}

/// Every `\r\n`, `\n` and lone `\r` in `s` as `ending`.
fn with_line_ending(s: &str, ending: LineEnding) -> Cow<'_, str> {
    if !s.contains(['\r', '\n']) {
        return Cow::Borrowed(s);
    }
    let nl = ending.as_str();
    let mut out = String::with_capacity(s.len() + 8);
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push_str(nl);
            }
            '\n' => out.push_str(nl),
            c => out.push(c),
        }
    }
    Cow::Owned(out)
}

/// The offsets where `needle` starts in `hay`, overlapping ones included
/// (so `aa` occurs twice in `aaa`).
fn occurrences<'a>(hay: &'a str, needle: &'a str) -> impl Iterator<Item = usize> + 'a {
    let mut from = 0;
    std::iter::from_fn(move || {
        let p = from + hay.get(from..)?.find(needle)?;
        // On to the next char, not past the match.
        from = p + hay
            .get(p..)
            .and_then(|t| t.chars().next())
            .map_or(1, char::len_utf8);
        Some(p)
    })
}

/// Find each replacement's matches in `text` (a Document's text, without
/// its BOM) and plan the edit: the pieces, sorted by position, with their
/// new text in `ending`. A piece whose text already reads that way is left
/// out, so a no-op edit plans no pieces.
pub fn plan(
    text: &str,
    ending: LineEnding,
    edits: &[Replacement],
) -> Result<Vec<Piece>, AgentEditError> {
    if edits.is_empty() {
        return Err(AgentEditError::Empty);
    }
    let folded = Folded::new(text);
    let mut pieces: Vec<Piece> = vec![];
    for (i, r) in edits.iter().enumerate() {
        let new = with_line_ending(&r.new, ending);
        if r.old.is_empty() {
            if !text.is_empty() {
                return Err(AgentEditError::EmptyOld { replacement: i });
            }
            pieces.push(Piece {
                range: 0..0,
                text: new.into_owned(),
                replacement: i,
            });
            continue;
        }
        let old = Folded::new(&r.old);
        let old = old.text.as_ref();
        let starts: Vec<usize> = if r.all {
            folded.text.match_indices(old).map(|(p, _)| p).collect()
        } else {
            // The first, and how many there are, without keeping them.
            let (first, count) =
                occurrences(&folded.text, old).fold((None, 0), |(f, n), p| (f.or(Some(p)), n + 1));
            if count > 1 {
                return Err(AgentEditError::Ambiguous {
                    replacement: i,
                    count,
                });
            }
            first.into_iter().collect()
        };
        if starts.is_empty() {
            // Found only as bytes that split a CRLF (`a\r` in `a\r\nb`)?
            let split = occurrences(text, &r.old).any(|p| {
                crate::splits_crlf(text.as_bytes(), p)
                    || crate::splits_crlf(text.as_bytes(), p + r.old.len())
            });
            return Err(if split {
                AgentEditError::SplitsCrlf { replacement: i }
            } else {
                AgentEditError::NoMatch { replacement: i }
            });
        }
        for p in starts {
            pieces.push(Piece {
                range: folded.original(p)..folded.original(p + old.len()),
                text: new.to_string(),
                replacement: i,
            });
        }
    }
    pieces.sort_by_key(|p| (p.range.start, p.range.end));
    for w in pieces.windows(2) {
        let [a, b] = w else { continue };
        if b.range.start < a.range.end || a.range.start == b.range.start {
            let (x, y) = (
                a.replacement.min(b.replacement),
                a.replacement.max(b.replacement),
            );
            return Err(AgentEditError::Overlap {
                first: x,
                second: y,
            });
        }
    }
    pieces.retain(|p| text.get(p.range.clone()) != Some(p.text.as_str()));
    if starts_with_bom(text, &pieces) && !text.starts_with('\u{FEFF}') {
        return Err(AgentEditError::StartsWithBom);
    }
    Ok(pieces)
}

/// Whether `text` with `pieces` applied starts with U+FEFF.
fn starts_with_bom(text: &str, pieces: &[Piece]) -> bool {
    // The result is the untouched spans and the pieces' texts in turn:
    // the first non-empty one decides, and nothing is copied.
    let bom = |s: &str| s.starts_with('\u{FEFF}');
    let mut at = 0;
    for p in pieces {
        let before = text.get(at..p.range.start).unwrap_or_default();
        if !before.is_empty() {
            return bom(before);
        }
        if !p.text.is_empty() {
            return bom(&p.text);
        }
        at = p.range.end;
    }
    bom(text.get(at..).unwrap_or_default())
}

/// Where each piece's text lies once all of `pieces` (sorted, as `plan`
/// returns them) are applied.
pub fn landed(pieces: &[Piece]) -> Vec<Range<usize>> {
    let mut shift: isize = 0;
    pieces
        .iter()
        .map(|p| {
            let start = p.range.start.saturating_add_signed(shift);
            shift += p.text.len() as isize - p.range.len() as isize;
            start..start + p.text.len()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Buffer;
    use proptest::prelude::*;

    fn rep(old: &str, new: &str) -> Replacement {
        Replacement {
            old: old.into(),
            new: new.into(),
            all: false,
        }
    }

    fn all(old: &str, new: &str) -> Replacement {
        Replacement {
            all: true,
            ..rep(old, new)
        }
    }

    /// Plan and apply to a Buffer opened from `bytes`; the saved bytes.
    fn edit(bytes: &str, edits: &[Replacement]) -> Result<String, AgentEditError> {
        let mut b = Buffer::open(bytes.as_bytes()).unwrap();
        let pieces = plan(&b.text(), b.line_ending(), edits)?;
        let e: Vec<_> = pieces
            .iter()
            .map(|p| (p.range.clone(), p.text.as_str()))
            .collect();
        b.replace_all(&e).unwrap();
        Ok(String::from_utf8(b.save_bytes()).unwrap())
    }

    #[test]
    fn a_unique_match_is_replaced() {
        assert_eq!(
            edit("one two three", &[rep("two", "2")]).unwrap(),
            "one 2 three"
        );
    }

    #[test]
    fn several_matches_fail_with_the_count_unless_all() {
        assert_eq!(
            edit("a b a b a", &[rep("a", "x")]),
            Err(AgentEditError::Ambiguous {
                replacement: 0,
                count: 3
            })
        );
        assert_eq!(edit("a b a b a", &[all("a", "x")]).unwrap(), "x b x b x");
        // Overlapping occurrences count; `all` takes them left to right.
        assert_eq!(
            edit("aaa", &[rep("aa", "b")]),
            Err(AgentEditError::Ambiguous {
                replacement: 0,
                count: 2
            })
        );
        assert_eq!(edit("aaa", &[all("aa", "b")]).unwrap(), "ba");
    }

    #[test]
    fn no_match_names_the_replacement() {
        assert_eq!(
            edit("abc", &[rep("a", "x"), rep("zz", "y")]),
            Err(AgentEditError::NoMatch { replacement: 1 })
        );
        assert_eq!(edit("abc", &[]), Err(AgentEditError::Empty));
    }

    #[test]
    fn several_replacements_match_the_text_before_the_edit() {
        // The second old text is the first's new one: it must already be
        // there, and the first's result is not searched.
        assert_eq!(
            edit("cat dog", &[rep("cat", "dog!"), rep("dog", "cat")]).unwrap(),
            "dog! cat"
        );
        assert_eq!(
            edit("abcd", &[rep("abc", "x"), rep("bcd", "y")]),
            Err(AgentEditError::Overlap {
                first: 0,
                second: 1
            })
        );
        // Touching is fine.
        assert_eq!(
            edit("abcd", &[rep("cd", "Y"), rep("ab", "X")]).unwrap(),
            "XY"
        );
    }

    #[test]
    fn empty_old_only_in_an_empty_document() {
        assert_eq!(edit("", &[rep("", "# Title\n")]).unwrap(), "# Title\n");
        assert_eq!(
            edit("x", &[rep("", "y")]),
            Err(AgentEditError::EmptyOld { replacement: 0 })
        );
        assert_eq!(
            edit("", &[rep("", "a"), rep("", "b")]),
            Err(AgentEditError::Overlap {
                first: 0,
                second: 1
            })
        );
    }

    #[test]
    fn old_equal_to_new_plans_nothing() {
        let t = "keep me";
        assert_eq!(plan(t, LineEnding::Lf, &[rep("keep", "keep")]), Ok(vec![]));
        // The match must still be there.
        assert_eq!(
            plan(t, LineEnding::Lf, &[rep("gone", "gone")]),
            Err(AgentEditError::NoMatch { replacement: 0 })
        );
    }

    #[test]
    fn line_endings_match_either_way_and_new_text_takes_the_documents() {
        let crlf = "one\r\ntwo\r\nthree\r\n";
        assert_eq!(
            edit(crlf, &[rep("one\ntwo", "1\n2\n2b")]).unwrap(),
            "1\r\n2\r\n2b\r\nthree\r\n"
        );
        // `\r\n` in old matches `\n` in an LF Document too.
        assert_eq!(
            edit("a\nb\n", &[rep("a\r\nb", "c\r\nd")]).unwrap(),
            "c\nd\n"
        );
        // A match that ends with the line break takes the whole CRLF.
        assert_eq!(edit(crlf, &[rep("two\n", "")]).unwrap(), "one\r\nthree\r\n");
        assert_eq!(edit(crlf, &[rep("\nthree", "")]).unwrap(), "one\r\ntwo\r\n");
        // An old text identical apart from line endings is a no-op.
        assert_eq!(
            plan(crlf, LineEnding::CrLf, &[rep("one\ntwo", "one\ntwo")]),
            Ok(vec![])
        );
    }

    #[test]
    fn a_match_that_splits_a_crlf_is_refused() {
        assert_eq!(
            edit("a\r\nb", &[rep("a\r", "x")]),
            Err(AgentEditError::SplitsCrlf { replacement: 0 })
        );
        assert_eq!(
            edit("a\r\nb", &[rep("\nb", "x")]).unwrap(),
            "ax",
            "folded, `\\nb` is the whole CRLF and b"
        );
        // A lone CR is ordinary text.
        assert_eq!(edit("a\rb", &[rep("a\r", "x")]).unwrap(), "xb");
    }

    #[test]
    fn the_edit_never_starts_the_document_with_a_bom() {
        assert_eq!(
            edit("abc", &[rep("a", "\u{FEFF}a")]),
            Err(AgentEditError::StartsWithBom)
        );
        assert_eq!(
            edit("x\u{FEFF}y", &[rep("x", "")]),
            Err(AgentEditError::StartsWithBom),
            "a deletion that would bring one to the front"
        );
        // Elsewhere it is just a character; a Document with a BOM keeps it.
        assert_eq!(edit("abc", &[rep("b", "\u{FEFF}")]).unwrap(), "a\u{FEFF}c");
        assert_eq!(
            edit("\u{FEFF}abc", &[rep("a", "z")]).unwrap(),
            "\u{FEFF}zbc"
        );
    }

    #[test]
    fn the_bom_check_looks_only_at_the_first_text_of_the_result() {
        let p = |r: Range<usize>, t: &str| Piece {
            range: r,
            text: t.into(),
            replacement: 0,
        };
        let text = "\u{FEFF}x";
        // Deleting everything before the U+FEFF brings it to the front;
        // an empty piece in front of text decides nothing.
        assert!(starts_with_bom("ab\u{FEFF}", &[p(0..2, "")]));
        assert!(!starts_with_bom("ab\u{FEFF}", &[p(0..1, "")]));
        assert!(starts_with_bom(text, &[p(0..0, "")]));
        assert!(!starts_with_bom(text, &[p(0..0, "y")]));
        assert!(!starts_with_bom("", &[]));
        // A long untouched prefix decides without the rest.
        let long = format!("{}\u{FEFF}", "a".repeat(10_000));
        assert!(!starts_with_bom(&long, &[p(10_000..10_003, "")]));
    }

    #[test]
    fn ambiguity_counts_every_occurrence() {
        let text = "ab".repeat(5000);
        assert_eq!(
            plan(&text, LineEnding::Lf, &[rep("ab", "x")]),
            Err(AgentEditError::Ambiguous {
                replacement: 0,
                count: 5000
            })
        );
        assert_eq!(occurrences("aaaa", "aa").collect::<Vec<_>>(), vec![0, 1, 2]);
    }

    #[test]
    fn landed_ranges_follow_earlier_pieces() {
        let p = plan("aXbXc", LineEnding::Lf, &[all("X", "--")]).unwrap();
        assert_eq!(landed(&p), vec![1..3, 4..6]);
    }

    #[test]
    fn a_large_replace_all_is_one_change_other_views_can_follow() {
        let text = "x ".repeat(1000);
        let mut b = Buffer::open(format!("{text}END").as_bytes()).unwrap();
        let r0 = b.revision();
        let pieces = plan(&b.text(), b.line_ending(), &[all("x", "yy")]).unwrap();
        let e: Vec<_> = pieces
            .iter()
            .map(|p| (p.range.clone(), p.text.as_str()))
            .collect();
        b.replace_all(&e).unwrap();
        let mut o = [2000];
        assert!(b.map_offsets(r0, &mut o), "one change, within the log");
        assert_eq!(b.slice(o[0]..o[0] + 3).as_deref(), Some("END"));
        // Undo is one step, and one change too.
        let r1 = b.revision();
        b.undo().unwrap();
        let mut o = [3000];
        assert!(b.map_offsets(r1, &mut o));
        assert_eq!(o, [2000]);
        assert_eq!(b.text(), format!("{text}END"));
        assert!(b.undo().is_none(), "a single undo step");
    }

    proptest! {
        /// Every byte outside the matches is kept, in order, and each
        /// match holds its new text: Untouched Text is untouched (ADR-0002).
        #[test]
        fn untouched_bytes_are_preserved(
            body in "(a|b|c|\r\n|\n|\r| |\u{e9})*",
            old in "(a|b|\n|\r\n)(a|b|c|\n){0,2}",
            new in "(x|y|\n|\r\n){0,3}",
            all_ in any::<bool>(),
            bom in any::<bool>(),
        ) {
            let bytes = format!("{}{body}", if bom { "\u{FEFF}" } else { "" });
            let mut b = Buffer::open(bytes.as_bytes()).unwrap();
            let text = b.text();
            let r = Replacement { old, new, all: all_ };
            let Ok(pieces) = plan(&text, b.line_ending(), &[r]) else {
                return Ok(());
            };
            let e: Vec<_> = pieces.iter().map(|p| (p.range.clone(), p.text.as_str())).collect();
            b.replace_all(&e).unwrap();
            // The text before, each untouched span copied and each match
            // swapped for its new text, is exactly the text after.
            let mut want = String::new();
            let mut at = 0;
            for p in &pieces {
                want.push_str(text.get(at..p.range.start).unwrap());
                want.push_str(&p.text);
                prop_assert!(!crate::splits_crlf(text.as_bytes(), p.range.start));
                prop_assert!(!crate::splits_crlf(text.as_bytes(), p.range.end));
                at = p.range.end;
            }
            want.push_str(text.get(at..).unwrap());
            prop_assert_eq!(b.text(), want);
            for (p, l) in pieces.iter().zip(landed(&pieces)) {
                prop_assert_eq!(b.slice(l), Some(p.text.clone()));
            }
            prop_assert_eq!(b.has_bom(), bom);
            // Undo gives back the very bytes.
            if !pieces.is_empty() {
                b.undo().unwrap();
                prop_assert_eq!(b.save_bytes(), bytes.into_bytes());
            }
        }
    }
}
