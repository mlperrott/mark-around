//! Enter in a list item or block quote (PRD 4.3): the new line carries the
//! item's prefix, and Enter on an empty item leaves the list, as minimal
//! text edits on the caret's line alone (ADR-0002). Lines below are never
//! touched, so an ordered list is not renumbered.
//!
//! Whether a line is a list item or quote line comes from pulldown-cmark
//! (ADR-0003), never from the line's prefix alone: [`role`] parses the
//! top-level block around the line (or, in a long list, a window of it)
//! and says whether a list item starts on the line, or the line is only in
//! a quote, or neither (code, HTML, math, a table, a heading, or a line
//! that merely looks like an item). [`prefix`] is the cheap check that
//! comes first, so plain lines never reach the parser. [`enter`] then
//! reads the caret's line with the Ribbon commands' prefix parsing.

use crate::commands::{anatomy, indent, map, Line, Outcome, TextEdit};
use crate::{dialect_options, BlockIndex, BlockKind};
use pulldown_cmark::{Event, Parser, Tag};
use std::ops::Range;

/// What a line is to Enter and Tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// A list item starts on the line: Enter continues the list, Tab and
    /// Shift+Tab indent and outdent it.
    Item,
    /// The line is in a block quote and no list item starts on it: Enter
    /// continues only the quote markers (and indentation).
    Quote,
}

/// What the line's prefix alone suggests: a list marker (`Item`), quote
/// markers only (`Quote`), or neither (`None`), for which Enter and Tab
/// need not look further. Only [`role`] says what the line really is.
pub fn prefix(line: &str) -> Option<Role> {
    let a = anatomy(line);
    if a.marker.is_some() {
        Some(Role::Item)
    } else if a.quote_end > 0 {
        Some(Role::Quote)
    } else {
        None
    }
}

/// The Document, line by line, as [`role`] reads it. Lines are numbered
/// from 0; a line's text has no terminator.
pub trait Lines {
    fn line_of(&self, offset: usize) -> usize;
    fn line_start(&self, line: usize) -> usize;
    fn line_text(&self, line: usize) -> String;
    /// The text in `range`, `None` if it is not on char boundaries.
    fn slice(&self, range: Range<usize>) -> Option<String>;
}

/// How far [`role`] looks, in lines, above and below the line for a
/// top-level item of a long list to start its window at. Past it, the
/// whole list is parsed.
const WINDOW_SCAN: usize = 256;

/// What `line` of `text` is to Enter and Tab, from `index`, the block
/// index of `text` (ADR-0003):
///
/// - `Item` when a list item starts on the line, and the line is in no
///   code block, HTML block, display math, table or heading;
/// - `Quote` when it is in a block quote (or alert) instead, under the
///   same conditions;
/// - `None` otherwise: in Front Matter, code, HTML, math, a table or a
///   heading (a setext underline `- ` included) at any depth, or where a
///   marker is only text (`2.` that cannot interrupt a paragraph, a lazy
///   continuation line).
///
/// Only the top-level block holding the line is parsed. In a list, that
/// is a window from the nearest line above that starts one of its
/// top-level items to the next one below, so a keystroke in a 5 MB list
/// parses a few lines, not the list.
pub fn role(index: &BlockIndex, text: &impl Lines, line: usize) -> Option<Role> {
    role_in(index, text, line, true)
}

fn role_in(index: &BlockIndex, text: &impl Lines, line: usize, window: bool) -> Option<Role> {
    let ls = text.line_start(line);
    let own = text.line_text(line);
    let le = ls.checked_add(own.len())?;
    // The top-level block overlapping the line.
    let blocks = index.blocks();
    let i = blocks.partition_point(|b| b.range.end <= ls);
    let block = blocks.get(i).filter(|b| b.range.start <= le)?;
    if !matches!(
        block.kind,
        BlockKind::List | BlockKind::BlockQuote | BlockKind::Alert | BlockKind::Footnote
    ) {
        return None;
    }
    let first = text.line_of(block.range.start);
    let last = text.line_of(block.range.end.saturating_sub(1).max(block.range.start));
    let mut from = text.line_start(first);
    let mut to = block.range.end;
    if window && block.kind == BlockKind::List {
        if let Some(kind) = marker_kind(&text.line_text(first)) {
            let starts_item = |l: usize| top_level_item(&text.line_text(l), kind);
            // Above: the nearest line at or above `line` starting a
            // top-level item; else the list's start.
            if let Some(l) = (first..=line)
                .rev()
                .take(WINDOW_SCAN)
                .find(|&l| starts_item(l))
            {
                from = text.line_start(l);
            }
            // Below: the next one; else the list's end.
            if let Some(l) = (line + 1..=last)
                .take(WINDOW_SCAN)
                .find(|&l| starts_item(l))
            {
                to = text.line_start(l);
            }
        }
    }
    let src = text.slice(from..to)?;
    let overlaps = |r: &Range<usize>| r.start <= le && r.end > ls;
    let (mut item, mut quote) = (false, false);
    for (ev, r) in Parser::new_ext(&src, dialect_options()).into_offset_iter() {
        let r = from + r.start..from + r.end;
        if r.start > le {
            // Events come in Document order: nothing later is on the line.
            break;
        }
        match ev {
            Event::Start(
                Tag::CodeBlock(_) | Tag::HtmlBlock | Tag::Heading { .. } | Tag::Table(_),
            ) if overlaps(&r) => return None,
            // `$$` math over several lines; `$$x$$` within the line is
            // inline.
            Event::DisplayMath(_) if overlaps(&r) && !(ls <= r.start && r.end <= le) => {
                return None
            }
            // An item starts on the line. pulldown-cmark may start an
            // item's range at the blank line before it: only blank lines
            // (and their quote markers) may come between.
            Event::Start(Tag::Item)
                if overlaps(&r)
                    && (ls <= r.start
                        || src.get(r.start - from..ls - from).is_some_and(|gap| {
                            gap.bytes()
                                .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'>'))
                        })) =>
            {
                item = true
            }
            Event::Start(Tag::BlockQuote(_)) if overlaps(&r) => quote = true,
            _ => {}
        }
    }
    // An item can only start where the line has a marker (not, say, on
    // a bare `>` line before a nested item).
    if item && prefix(&own) == Some(Role::Item) {
        Some(Role::Item)
    } else if quote {
        Some(Role::Quote)
    } else {
        None
    }
}

/// A list marker's kind: its bullet, or an ordered marker's delimiter.
fn marker_kind(line: &str) -> Option<u8> {
    let a = anatomy(line);
    let (m, _) = a.marker?;
    line.as_bytes().get(m.end.checked_sub(1)?).copied()
}

/// Whether `line`, in a top-level list whose markers are of `kind`,
/// starts one of its top-level items: its marker is in column 0 and of
/// the list's kind. Such a line never continues an item above it (it is
/// not indented enough to), so the list's structure from it on does not
/// depend on the lines above.
fn top_level_item(line: &str, kind: u8) -> bool {
    !line.starts_with([' ', '\t', '>'])
        && anatomy(line)
            .marker
            .is_some_and(|(m, _)| m.start == 0 && line.as_bytes().get(m.end - 1) == Some(&kind))
}

/// `line` holds nothing but quote markers and blanks.
fn is_blank(line: &str) -> bool {
    line.bytes().all(|b| matches!(b, b' ' | b'\t' | b'>'))
}

/// Largest list number CommonMark allows: nine digits.
const MAX_DIGITS: usize = 9;

/// What Enter does with the selection `anchor`/`caret` on `line`, a list
/// item or block quote line without its terminator, starting at Document
/// offset `start`. `eol` is the Document's line ending.
///
/// - On an item with text: the line breaks at the caret, and the new line
///   starts with the same quote markers and indentation, then the same
///   bullet, the next number (keeping `.` or `)`), or an unchecked task.
///   The text after the caret moves to the new item, without the spaces
///   that followed the caret. A caret inside the prefix breaks the line
///   where the text starts. A selection on the line is replaced; the
///   prefix never is.
/// - On an empty item (only its marker): a nested item moves out a level,
///   as Outdent does, with no new line. Otherwise the marker goes, and what
///   is typed next is a new paragraph, in the quote around the list if there
///   is one: the line is left blank and the caret goes to a new line under
///   it. Without the blank line the paragraph would be a lazy continuation
///   of the item above. An empty quote line loses its innermost `>` in the
///   same way. Where `above`, the line above, is blank or there is none, no
///   line is added.
///
/// `role` is what [`role`] says the line is. As a `Quote` line, a list
/// marker on it is text: the new line gets only the quote markers and
/// indentation.
///
/// `None` when the line has no list marker (as an `Item`) or quote marker
/// (as a `Quote`), holds a line break, or the offsets are not on the line
/// (out of it, or not on a char boundary), or so near `usize::MAX` that
/// the new line would overflow.
pub fn enter(
    line: &str,
    start: usize,
    anchor: usize,
    caret: usize,
    eol: &str,
    role: Role,
    above: Option<&str>,
) -> Option<Outcome> {
    if line.contains(['\n', '\r']) {
        return None;
    }
    // No Document is longer than `isize::MAX` bytes (Rust's allocation
    // limit): refuse offsets where the line and what Enter adds to it
    // (at most the line again, the line ending and a few markers) would
    // not fit, so no sum below overflows, nor `map`'s signed arithmetic.
    let room = line
        .len()
        .checked_mul(2)
        .and_then(|n| n.checked_add(eol.len()))
        .and_then(|n| n.checked_add(16))
        .and_then(|n| start.checked_add(n))?;
    if room > isize::MAX as usize {
        return None;
    }
    let rel = |o: usize| {
        o.checked_sub(start)
            .filter(|&r| r <= line.len() && line.is_char_boundary(r))
    };
    let (s, e) = (rel(anchor.min(caret))?, rel(anchor.max(caret))?);
    let a = anatomy(line);
    // Where the item's text starts: after the marker (and task box), or
    // after a quote line's markers and indentation.
    let (marker, task, content) = match role {
        Role::Item => (Some(a.marker.clone()?), a.task.clone(), a.marker_end),
        Role::Quote if a.quote_end > 0 => (None, None, a.indent_end),
        Role::Quote => return None,
    };
    let rest = line.get(content..)?;
    let at = |r: std::ops::Range<usize>, text: String| TextEdit {
        range: start + r.start..start + r.end,
        text,
    };
    if s == e && rest.trim_matches([' ', '\t']).is_empty() {
        // A nested item moves out a level.
        if marker.is_some() && a.indent_end > a.quote_end {
            let edits = indent(&[Line { start, text: line }], false);
            if !edits.is_empty() {
                let c = map(&edits, start + e, true);
                return Some(Outcome {
                    edits,
                    anchor: c,
                    caret: c,
                });
            }
            // Indented by something Outdent leaves alone: the indentation
            // and marker go.
        }
        // The line keeps these quote markers and loses the rest.
        let quote = match marker {
            Some(_) => line.get(..a.quote_end)?,
            None => line.get(..line.get(..a.quote_end)?.rfind('>')?)?,
        };
        let (from, text) = if above.is_none_or(is_blank) {
            (quote.len(), String::new())
        } else {
            let blank = quote.trim_end_matches([' ', '\t']).len();
            (blank, format!("{eol}{quote}"))
        };
        // Wherever on the line the caret was, the new paragraph's start.
        let c = start + from + text.len();
        return Some(Outcome {
            edits: vec![at(from..line.len(), text)],
            anchor: c,
            caret: c,
        });
    }
    let cut = s.max(content);
    let end = e.max(cut);
    let end = end
        + line
            .get(end..)?
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
    let mut text = String::from(eol);
    text.push_str(line.get(..a.indent_end)?);
    if let Some((m, ordered)) = &marker {
        let marker = line.get(m.clone())?;
        if *ordered {
            let digits = marker.get(..marker.len() - 1)?;
            let delim = marker.get(marker.len() - 1..)?;
            let next = digits.parse::<u64>().ok()?.checked_add(1)?;
            let next = format!("{next:0w$}", w = digits.len());
            // Past nine digits it would not be a list marker.
            text.push_str(if next.len() > MAX_DIGITS {
                digits
            } else {
                &next
            });
            text.push_str(delim);
        } else {
            text.push_str(marker);
        }
        let spacing = line.get(m.end..task.as_ref().map_or(content, |t| t.start))?;
        text.push_str(if spacing.is_empty() { " " } else { spacing });
        if task.is_some() {
            text.push_str("[ ] ");
        }
    }
    let c = start.checked_add(cut)?.checked_add(text.len())?;
    Some(Outcome {
        edits: vec![at(cut..end, text)],
        anchor: c,
        caret: c,
    })
}

#[cfg(test)]
mod tests {
    use super::prefix;
    use proptest::prelude::*;

    /// `super::enter` with the role the prefix suggests: these tests are
    /// about the edits, not the structure.
    fn enter(
        line: &str,
        start: usize,
        anchor: usize,
        caret: usize,
        eol: &str,
    ) -> Option<crate::commands::Outcome> {
        super::enter(line, start, anchor, caret, eol, prefix(line)?, None)
    }

    /// Press Enter on `src`, one line with the caret at `|`, and give the
    /// result with the caret at `|`; `None` when Enter is a plain line
    /// break there.
    fn press(src: &str, eol: &str) -> Option<String> {
        let at = src.find('|').unwrap();
        let line = src.replace('|', "");
        let out = enter(&line, 0, at, at, eol)?;
        assert_eq!(out.anchor, out.caret);
        let (r, with) = out.splice(&line, 0)?;
        let mut text = line.clone();
        text.replace_range(r, &with);
        text.insert(out.caret, '|');
        Some(text)
    }

    fn check(cases: &[(&str, &str)]) {
        for (src, want) in cases {
            assert_eq!(press(src, "\n").as_deref(), Some(*want), "{src:?}");
        }
    }

    #[test]
    fn each_marker_continues_at_the_end() {
        check(&[
            ("- item|", "- item\n- |"),
            ("* item|", "* item\n* |"),
            ("+ item|", "+ item\n+ |"),
            ("1. item|", "1. item\n2. |"),
            ("1) item|", "1) item\n2) |"),
            ("9. nine|", "9. nine\n10. |"),
            ("9) nine|", "9) nine\n10) |"),
            ("09. zero|", "09. zero\n10. |"),
            ("007. bond|", "007. bond\n008. |"),
            ("999999999. max|", "999999999. max\n999999999. |"),
            ("- [ ] task|", "- [ ] task\n- [ ] |"),
            ("- [x] done|", "- [x] done\n- [ ] |"),
            ("* [X] done|", "* [X] done\n* [ ] |"),
            ("3. [x] done|", "3. [x] done\n4. [ ] |"),
            ("> quote|", "> quote\n> |"),
            (">quote|", ">quote\n>|"),
            ("> > deep|", "> > deep\n> > |"),
            (">   indented|", ">   indented\n>   |"),
            ("> - in quote|", "> - in quote\n> - |"),
            ("> 1. in quote|", "> 1. in quote\n> 2. |"),
            ("> > - [ ] t|", "> > - [ ] t\n> > - [ ] |"),
            ("  - nested|", "  - nested\n  - |"),
            ("\t- tab|", "\t- tab\n\t- |"),
            ("   1. three|", "   1. three\n   2. |"),
            ("1.  wide|", "1.  wide\n2.  |"),
            ("-\tafter tab|", "-\tafter tab\n-\t|"),
            ("- ünïcode ✓|", "- ünïcode ✓\n- |"),
            // Trailing spaces before the caret are the user's: kept.
            ("- item  |", "- item  \n- |"),
        ]);
    }

    #[test]
    fn the_middle_of_an_item_splits_it() {
        check(&[
            ("- buy |milk", "- buy \n- |milk"),
            ("- buy| milk", "- buy\n- |milk"),
            ("- buy|   milk", "- buy\n- |milk"),
            ("1. one |two", "1. one \n2. |two"),
            ("- [x] a|b", "- [x] a\n- [ ] |b"),
            ("> a|b", "> a\n> |b"),
            ("> - a|b", "> - a\n> - |b"),
            // A caret inside the prefix breaks where the text starts: a new
            // empty item above.
            ("|- item", "- \n- |item"),
            ("-| item", "- \n- |item"),
            ("- [|x] t", "- [x] \n- [ ] |t"),
            ("|> q", "> \n> |q"),
        ]);
    }

    #[test]
    fn an_empty_item_leaves_the_list() {
        check(&[
            ("- |", "|"),
            ("-|", "|"),
            ("* |", "|"),
            ("1. |", "|"),
            ("10) |", "|"),
            ("- [ ] |", "|"),
            ("- [x]|", "|"),
            ("- |  ", "|"),
            ("|- ", "|"),
            // In a quote, the list ends and the quote stays.
            ("> - |", "> |"),
            ("> 2. |", "> |"),
            // An empty quote line loses its innermost `>`.
            ("> |", "|"),
            (">|", "|"),
            ("> > |", "> |"),
            (">> |", ">|"),
            // A nested item moves out a level, as Outdent does.
            ("  - |", "- |"),
            ("    - |", "  - |"),
            ("   1. |", "1. |"),
            ("\t- |", "- |"),
            ("> \t- |", "> - |"),
            (">   - [ ] |", "> - [ ] |"),
        ]);
    }

    /// Under a line of text, a blank line keeps what is typed next out of
    /// the item or quote left: as GitHub reads it, the text after it is in
    /// neither.
    #[test]
    fn leaving_under_text_leaves_a_blank_line() {
        let leave = |src: &str, above: &str| {
            let at = src.find('|').unwrap();
            let line = src.replace('|', "");
            let out =
                super::enter(&line, 0, at, at, "\n", prefix(&line).unwrap(), Some(above)).unwrap();
            let (r, with) = out.splice(&line, 0).unwrap();
            let mut text = line.clone();
            text.replace_range(r, &with);
            text.insert(out.caret, '|');
            text
        };
        for (src, above, want) in [
            ("- |", "- a", "\n|"),
            ("2. |", "1. a", "\n|"),
            ("- [ ] |", "- [ ] a", "\n|"),
            ("> - |", "> - a", ">\n> |"),
            ("> |", "> a", "\n|"),
            ("> > |", "> > a", ">\n> |"),
            (">> |", ">> a", ">\n>|"),
            // Out a level: still in the list.
            ("  - |", "  - b", "- |"),
            // Wherever on the line the caret is.
            ("|- ", "- a", "\n|"),
            ("-| ", "- a", "\n|"),
            (">| - ", "> - a", ">\n> |"),
            // A blank line is there already.
            ("- |", "", "|"),
            (">| - ", ">", "> |"),
            ("- |", "  ", "|"),
            ("> - |", ">", "> |"),
            ("> |", "> ", "|"),
        ] {
            assert_eq!(leave(src, above), want, "{src:?} under {above:?}");
        }
        // What is typed there is in no list or quote.
        for (doc, depth) in [("- a\n- |", 0), ("> a\n> |", 0), ("> - a\n> - |", 1)] {
            let (above, line) = doc.split_once('\n').unwrap();
            let text = format!("{above}\n{}", leave(line, above).replace('|', "word"));
            let mut open = 0;
            for ev in pulldown_cmark::Parser::new(&text) {
                use pulldown_cmark::{Event::*, Tag, TagEnd};
                match ev {
                    Start(Tag::Item | Tag::BlockQuote(_)) => open += 1,
                    End(TagEnd::Item | TagEnd::BlockQuote(_)) => open -= 1,
                    Text(t) if &*t == "word" => assert_eq!(open, depth, "{text:?}"),
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn the_new_line_uses_the_documents_line_ending() {
        assert_eq!(press("- a|", "\r\n").as_deref(), Some("- a\r\n- |"));
        assert_eq!(press("1. a|b", "\r\n").as_deref(), Some("1. a\r\n2. |b"));
        assert_eq!(press("- |", "\r\n").as_deref(), Some("|"));
    }

    #[test]
    fn a_selection_on_the_line_is_replaced_but_not_the_prefix() {
        let line = "- abcd";
        let out = enter(line, 10, 13, 15, "\n").unwrap();
        let (r, with) = out.splice(line, 10).unwrap();
        assert_eq!((r, with.as_str()), (13..15, "\n- "));
        assert_eq!(out.caret, 16);
        // Selected from inside the prefix: only the text goes.
        let out = enter(line, 0, 4, 1, "\n").unwrap();
        assert_eq!(out.splice(line, 0).unwrap(), (2..4, "\n- ".into()));
        // A selection of the whole text still makes a new item.
        let out = enter(line, 0, 2, 6, "\n").unwrap();
        assert_eq!(out.splice(line, 0).unwrap(), (2..6, "\n- ".into()));
    }

    #[test]
    fn other_lines_and_bad_offsets_are_not_continued() {
        for src in [
            "plain|",
            "|",
            "    code|",
            "# heading|",
            "---|",
            "- - -|",
            "-item|",
            "1.item|",
            "1234567890. ten digits|",
        ] {
            assert_eq!(press(src, "\n"), None, "{src:?}");
        }
        assert_eq!(enter("- a", 5, 4, 4, "\n"), None, "before the line");
        assert_eq!(enter("- a", 0, 4, 4, "\n"), None, "after the line");
        assert_eq!(enter("- é", 0, 3, 3, "\n"), None, "inside a char");
        assert_eq!(enter("- a\n- b", 0, 3, 3, "\n"), None, "two lines");
        assert_eq!(enter("- a", usize::MAX, 0, 0, "\n"), None);
        assert_eq!(enter("- a\rb", 0, 3, 3, "\n"), None, "a bare CR");
        assert_eq!(enter("- a\r", 0, 3, 3, "\n"), None, "a CR at the end");
    }

    /// Offsets near `usize::MAX` are refused, never overflowed: on the
    /// split path, the empty-item path and the nested empty-item path.
    #[test]
    fn offsets_near_the_top_are_refused() {
        for (line, at) in [
            ("- abc", 5),
            ("  - abc", 7),
            ("- ab", 3),
            ("- ", 2),
            ("    - ", 6),
            ("> ", 2),
        ] {
            for start in [
                usize::MAX - line.len(),
                usize::MAX - line.len() - 1,
                usize::MAX / 2,
                isize::MAX as usize - line.len(),
            ] {
                assert_eq!(
                    enter(line, start, start + at, start + at, "\n"),
                    None,
                    "{line:?} at {start}"
                );
            }
        }
        // Far enough below, the same lines are continued.
        let start = isize::MAX as usize / 2;
        assert!(enter("- abc", start, start + 5, start + 5, "\n").is_some());
        assert!(enter("  - ", start, start + 4, start + 4, "\n").is_some());
    }

    proptest! {
        /// Enter changes only the caret's line: the edit is inside it, the
        /// text before the break is kept, and the text after the caret
        /// moves to the new line with its leading blanks dropped.
        #[test]
        fn enter_edits_only_its_line(
            prefix in prop::sample::select(vec![
                "", "- ", "* ", "+ ", "1. ", "9) ", "- [ ] ", "- [x] ", "> ",
                "> > ", "> - ", "  - ", "\t1. ", ">", "-", "-\t",
            ]),
            body in "[ a-z\\[\\]>*-]{0,12}",
            at in 0usize..32,
            crlf in any::<bool>(),
            before in "[a-z\n]{0,8}",
            above in prop::option::of(prop::sample::select(vec!["", "> ", "- a", "> a"])),
        ) {
            let line = format!("{prefix}{body}");
            let caret = at.min(line.len());
            let start = before.len();
            let eol = if crlf { "\r\n" } else { "\n" };
            let out = super::prefix(&line).and_then(|role| {
                super::enter(&line, start, start + caret, start + caret, eol, role, above)
            });
            if let Some(out) = out {
                let doc = format!("{before}{line}\nafter");
                for e in &out.edits {
                    prop_assert!(start <= e.range.start && e.range.end <= start + line.len());
                }
                let (r, with) = out.splice(&line, start).unwrap();
                let mut new = doc.clone();
                new.replace_range(r.clone(), &with);
                prop_assert!(new.starts_with(&before));
                prop_assert!(new.ends_with("\nafter"));
                prop_assert!(new.is_char_boundary(out.caret) && out.caret <= new.len() - 6);
                let added = with.matches(eol).count();
                prop_assert!(added <= 1);
                // Never inside a line break, and on the line added.
                prop_assert!(!new.get(..out.caret).unwrap().ends_with('\r'));
                if added == 1 {
                    prop_assert!(out.caret >= r.start + with.find(eol).unwrap() + eol.len());
                }
                if added == 1 {
                    // The kept part of the line is the line up to the cut.
                    prop_assert_eq!(doc.get(..r.start), new.get(..r.start));
                    let moved = line.get(r.end - start..).unwrap().to_string();
                    let tail = format!("{moved}\nafter");
                    prop_assert!(new.ends_with(&tail));
                    prop_assert!(!moved.starts_with([' ', '\t']));
                }
            }
        }
    }
}

/// [`role`] read against the Document as a whole: the structure of
/// findings from the Neon review, in every kind of block.
#[cfg(test)]
mod role_tests {
    use super::{enter, role, role_in, Lines, Role};
    use crate::BlockIndex;
    use proptest::prelude::*;
    use std::ops::Range;

    /// A `&str` Document, line by line (LF, CRLF or bare CR line breaks
    /// are not distinguished here: the tests use LF).
    pub(crate) struct StrLines<'a> {
        text: &'a str,
        starts: Vec<usize>,
    }

    impl<'a> StrLines<'a> {
        pub(crate) fn new(text: &'a str) -> Self {
            let mut starts = vec![0];
            starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
            Self { text, starts }
        }
    }

    impl Lines for StrLines<'_> {
        fn line_of(&self, offset: usize) -> usize {
            self.starts.partition_point(|&s| s <= offset) - 1
        }
        fn line_start(&self, line: usize) -> usize {
            self.starts[line]
        }
        fn line_text(&self, line: usize) -> String {
            let end = self
                .starts
                .get(line + 1)
                .map_or(self.text.len(), |&e| e - 1);
            self.text.get(self.starts[line]..end).unwrap().to_string()
        }
        fn slice(&self, range: Range<usize>) -> Option<String> {
            self.text.get(range).map(str::to_owned)
        }
    }

    /// The role of the line holding `|` in `doc`.
    fn role_of(doc: &str) -> Option<Role> {
        let at = doc.find('|').unwrap();
        let text = doc.replace('|', "");
        let idx = BlockIndex::parse(&text);
        let lines = StrLines::new(&text);
        let line = lines.line_of(at);
        let windowed = role(&idx, &lines, line);
        assert_eq!(windowed, role_in(&idx, &lines, line, false), "{doc:?}");
        windowed
    }

    fn check(want: Option<Role>, docs: &[&str]) {
        for doc in docs {
            assert_eq!(role_of(doc), want, "{doc:?}");
        }
    }

    #[test]
    fn items_start_on_the_line() {
        check(
            Some(Role::Item),
            &[
                "- a|",
                "1. a|",
                "9) a|",
                "- [ ] t|",
                "> - a|",
                "> > - [x] a|",
                "- a\n  - b|",
                "- a\n- |",
                "  - indented|",
                "text\n\n- a|\n\nmore\n",
                // Loose nested lists: the isolated line would be code.
                "- parent\n\n    - child|",
                "- parent\n\n\t- child|",
                "1. parent\n\n   - child|",
                // A list in a footnote.
                "[^1]: first\n\n    - item|",
                // Inline `$$` math on the item's own line.
                "- see $$x$$ here|",
            ],
        );
    }

    #[test]
    fn quote_lines_without_an_item_continue_the_quote() {
        check(
            Some(Role::Quote),
            &[
                "> quote|",
                "> > deep|",
                "> [!NOTE]\n> alert|",
                "> a\n> |",
                // `2.` cannot interrupt a paragraph: text in the quote.
                "> some para\n> 2. not a list|",
                // The item's continuation line, in the quote.
                "> - a\n>   b|",
            ],
        );
    }

    /// Finding 1: blocks that a run of non-blank lines would misread.
    #[test]
    fn raw_blocks_with_blank_lines_are_not_lists() {
        let long = format!("```\n{}- a|\n```\n", "x\n".repeat(70));
        check(
            None,
            &[
                "```\n- a|\n```",
                "```\n\n- a|\n```\n",
                &long,
                "---\ntags:\n\n- a|\n---\n",
                "+++\n\n# - a|\n+++\n",
                "<!--\n\n- a|\n-->\n",
                "    - code|",
                "- item\n\n  ```\n\n  - x|\n  ```\n",
            ],
        );
    }

    /// Finding 2: raw blocks nested in lists and quotes.
    #[test]
    fn nested_raw_blocks_are_not_lists() {
        check(
            None,
            &[
                "- item\n\n  <div>\n  - a|\n  </div>\n",
                "> <div>\n> - a|\n> </div>\n",
                "- item\n\n  $$\n  2. x|\n  $$\n",
                "> $$\n> 2. x|\n> $$\n",
                "> |    - code\n",
                "> a\n>\n>     - code|\n",
                "- ```\n  - x|\n  ```\n",
                // Indented four past the item's text: code in the item.
                "1. parent\n\n       - child|",
            ],
        );
    }

    /// Finding 3: markers that are text or a setext underline, and
    /// headings.
    #[test]
    fn continuation_lines_and_headings_are_not_items() {
        check(
            None,
            &[
                "- first item\n  2. not a list|",
                "> some para\n> - |",
                "- heading\n  - |",
                "- heading\n  ---|",
                "para\n2. x|",
                "- a\nlazy|",
                "# - h|",
                "- # h|",
                "> # h|",
                "- heading|\n  ---\n",
                "plain|",
            ],
        );
    }

    /// A table row is text to Enter, in a quote too, where the line's
    /// prefix alone would continue it.
    #[test]
    fn table_rows_are_not_quote_lines() {
        for text in [
            "> | a | b |\n> |---|---|\n> | - c | d |",
            "- x\n\n  | a | b |\n  |---|---|\n  | - c | d |\n",
        ] {
            let idx = BlockIndex::parse(text);
            let lines = StrLines::new(text);
            let last = lines.line_of(text.trim_end().len());
            assert_eq!(role(&idx, &lines, last), None, "{text:?}");
            assert_eq!(role_in(&idx, &lines, last, false), None, "{text:?}");
        }
    }

    #[test]
    fn a_quote_line_continues_only_its_quote() {
        let line = "> 2. not a list";
        let out = enter(line, 0, line.len(), line.len(), "\n", Role::Quote, None).unwrap();
        assert_eq!(out.splice(line, 0).unwrap(), (15..15, "\n> ".into()));
        let line = ">   indented";
        let out = enter(line, 0, line.len(), line.len(), "\n", Role::Quote, None).unwrap();
        assert_eq!(out.splice(line, 0).unwrap(), (12..12, "\n>   ".into()));
        // Empty: the innermost `>` goes, not a "marker".
        let line = "> > - ";
        let out = enter(line, 0, line.len(), line.len(), "\n", Role::Quote, None);
        assert!(out.is_some());
        let line = "> ";
        let out = enter(line, 0, 2, 2, "\n", Role::Quote, None).unwrap();
        assert_eq!(out.splice(line, 0).unwrap(), (0..2, String::new()));
        // A line without quote markers is no quote line; one without a
        // marker no item.
        assert_eq!(enter("- a", 0, 3, 3, "\n", Role::Quote, None), None);
        assert_eq!(enter("> a", 0, 3, 3, "\n", Role::Item, None), None);
    }

    /// Lines a long list is made of, and the things that may hide in it.
    const PIECES: &[&str] = &[
        "- a",
        "- b",
        "* c",
        "+ d",
        "1. e",
        "2. f",
        "2) g",
        "10. h",
        "-",
        "- ",
        "---",
        "***",
        "  - i",
        "    - j",
        "  2. k",
        "lazy",
        "",
        "",
        "  ```",
        "```",
        "~~~",
        "  $$",
        "$$",
        "  <div>",
        "<div>",
        "  </div>",
        "</div>",
        "> q",
        "> - r",
        "  > s",
        "  ---",
        "  ===",
        "- [ ] t",
        "    code",
        "\t- u",
        "[^1]: v",
        "<!--",
        "-->",
        "- # h",
        "  | a | b |",
        "  |---|---|",
        "- ```",
        "1. ```",
        "   - w",
        "     x",
        "  - ",
        "- $$",
        "2.",
    ];

    proptest! {
        /// The window `role` parses in a list gives what parsing the
        /// whole top-level block gives, on every line.
        #[test]
        fn the_window_agrees_with_the_whole_block(
            lines in prop::collection::vec(prop::sample::select(PIECES), 1..48),
        ) {
            let text = lines.join("\n");
            let idx = BlockIndex::parse(&text);
            let l = StrLines::new(&text);
            for line in 0..lines.len() {
                prop_assert_eq!(
                    role(&idx, &l, line),
                    role_in(&idx, &l, line, false),
                    "line {} of {:?}", line, text
                );
            }
        }
    }

    /// How long Enter's and Tab's structure lookup takes in one list of
    /// 5 MB: `cargo test --release -p markaround-syntax -- --ignored
    /// --nocapture time_enter_and_tab_in_a_long_list`. For comparison, the
    /// Ribbon's whole-block parse (`BlockFormat`), which they used before.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn time_enter_and_tab_in_a_long_list() {
        use crate::commands::{apply, Command};
        use crate::format::BlockFormat;
        let doc: String = (0..50_000)
            .map(|i| {
                format!(
                    "- item number {i} with some text, and a bit more here to make it \
                     longer, longer still and still more text\n"
                )
            })
            .collect();
        let idx = BlockIndex::parse(&doc);
        let lines = StrLines::new(&doc);
        let line = 25_000;
        let start = lines.line_start(line);
        let text = lines.line_text(line);
        let caret = start + text.len();
        let n = 1000u32;
        let clock = std::time::Instant::now();
        for _ in 0..n {
            let r = role(&idx, &lines, line).unwrap();
            let t = lines.line_text(line);
            std::hint::black_box(enter(&t, start, caret, caret, "\n", r, None));
        }
        let enter_per = clock.elapsed() / n;
        let clock = std::time::Instant::now();
        for _ in 0..n {
            let r = role(&idx, &lines, line);
            assert_eq!(r, Some(Role::Item));
            let t = lines.line_text(line);
            std::hint::black_box(apply(Command::Indent, &t, start, caret, caret));
        }
        let tab_per = clock.elapsed() / n;
        let m = 10u32;
        let clock = std::time::Instant::now();
        for _ in 0..m {
            let f = BlockFormat::parse(&doc, 0).unwrap();
            std::hint::black_box(f.at(caret..caret));
        }
        let old_enter = clock.elapsed() / m;
        let clock = std::time::Instant::now();
        for _ in 0..m {
            std::hint::black_box(apply(Command::Indent, &doc, 0, caret, caret));
        }
        let old_tab = clock.elapsed() / m;
        // The block index's upkeep after Enter's edit, which every
        // View Mode pays.
        let r = role(&idx, &lines, line).unwrap();
        let out = enter(&text, start, caret, caret, "\n", r, None).unwrap();
        let (range, with) = out.splice(&text, start).unwrap();
        let mut new = doc.clone();
        new.replace_range(range.clone(), &with);
        let clock = std::time::Instant::now();
        let mut kept = idx.clone();
        for _ in 0..m {
            kept = idx.clone();
            kept.reparse(&new, range.start, "", with.len());
        }
        let upkeep = clock.elapsed() / m;
        assert_eq!(kept.blocks(), BlockIndex::parse(&new).blocks());
        // And after typing one character in the list.
        let mut typed = doc.clone();
        typed.insert(caret, 'x');
        let clock = std::time::Instant::now();
        for _ in 0..m {
            kept = idx.clone();
            kept.reparse(&typed, caret, "", 1);
        }
        let typing = clock.elapsed() / m;
        println!(
            "{} bytes: Enter {enter_per:?}, Tab {tab_per:?} per key; \
             before: whole-block BlockFormat {old_enter:?}, Indent over the block {old_tab:?}; \
             block index upkeep after Enter {upkeep:?}, after a typed character {typing:?}",
            doc.len()
        );
    }
}
