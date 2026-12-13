//! Enter in a list item or block quote (PRD 4.3): the new line carries the
//! item's prefix, and Enter on an empty item leaves the list, as minimal
//! text edits on the caret's line alone (ADR-0002). Lines below are never
//! touched, so an ordered list is not renumbered.
//!
//! The caller decides from the block index (ADR-0003) that the caret is in
//! a list item or block quote and not in code, math or HTML; this reads
//! the caret's line with the Ribbon commands' prefix parsing.

use crate::commands::{anatomy, indent, map, Line, Outcome, TextEdit};

/// The longest front matter looked for, in lines.
const FRONT_MATTER_LINES: usize = 1000;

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
/// - On an empty item (only its marker): no new line. A nested item moves
///   out a level, as Outdent does; otherwise the marker goes, leaving the
///   line in the quote around it or blank. An empty quote line loses its
///   innermost `>`.
///
/// `None` when the line has no list marker or quote marker, or the offsets
/// are not on the line (out of it, or not on a char boundary).
pub fn enter(line: &str, start: usize, anchor: usize, caret: usize, eol: &str) -> Option<Outcome> {
    if line.contains('\n') {
        return None;
    }
    let rel = |o: usize| {
        o.checked_sub(start)
            .filter(|&r| r <= line.len() && line.is_char_boundary(r))
    };
    let (s, e) = (rel(anchor.min(caret))?, rel(anchor.max(caret))?);
    let a = anatomy(line);
    if a.marker.is_none() && a.quote_end == 0 {
        return None;
    }
    // Where the item's text starts: after the marker (and task box), or
    // after a quote line's markers and indentation.
    let content = a.marker_end;
    let rest = line.get(content..)?;
    let at = |r: std::ops::Range<usize>, text: String| TextEdit {
        range: start + r.start..start + r.end,
        text,
    };
    if s == e && rest.trim_matches([' ', '\t']).is_empty() {
        let edits = match &a.marker {
            Some(_) if a.indent_end > a.quote_end => {
                let l = Line { start, text: line };
                let out = indent(&[l], false);
                if out.is_empty() {
                    // Indented by something Outdent leaves alone: the
                    // indentation and marker go.
                    vec![at(a.quote_end..line.len(), String::new())]
                } else {
                    out
                }
            }
            // The marker goes; the quote markers stay.
            Some(_) => vec![at(a.quote_end..line.len(), String::new())],
            None => {
                let gt = line.get(..a.quote_end)?.rfind('>')?;
                vec![at(gt..line.len(), String::new())]
            }
        };
        let c = map(&edits, start + e, true);
        return Some(Outcome {
            edits,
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
    if let Some((m, ordered)) = &a.marker {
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
        let spacing = line.get(m.end..a.task.as_ref().map_or(content, |t| t.start))?;
        text.push_str(if spacing.is_empty() { " " } else { spacing });
        if a.task.is_some() {
            text.push_str("[ ] ");
        }
    }
    let c = start + cut + text.len();
    Some(Outcome {
        edits: vec![at(cut..end, text)],
        anchor: c,
        caret: c,
    })
}

/// Whether line `n` (from 0) is in YAML front matter: from a first line
/// `---` to the next line that is `---` or `...`, which must come within
/// the first thousand lines. `lines` yields the Document's lines from the
/// first, without terminators, and is read only as far as that closing
/// line.
pub fn in_front_matter<S: AsRef<str>>(lines: impl IntoIterator<Item = S>, n: usize) -> bool {
    let trimmed = |l: &S| l.as_ref().trim_end_matches([' ', '\t', '\r']).to_owned();
    let mut it = lines.into_iter();
    if !it.next().is_some_and(|l| trimmed(&l) == "---") {
        return false;
    }
    for (i, l) in it.take(FRONT_MATTER_LINES).enumerate() {
        if matches!(trimmed(&l).as_str(), "---" | "...") {
            return n <= i + 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{enter, in_front_matter};
    use proptest::prelude::*;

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
    }

    #[test]
    fn front_matter_runs_from_the_first_line_to_its_closer() {
        let doc = ["---", "tags:", "- a", "---", "- b"];
        let fm: Vec<bool> = (0..doc.len()).map(|n| in_front_matter(doc, n)).collect();
        assert_eq!(fm, [true, true, true, true, false]);
        let dots = ["---", "- a", "...", "- b"];
        assert!(in_front_matter(dots, 1));
        assert!(!in_front_matter(dots, 3));
        // CRLF lines and trailing spaces still close it.
        assert!(in_front_matter(["--- ", "- a\r", "---\r"], 1));
        // Not on the first line, or never closed: no front matter.
        assert!(!in_front_matter(["", "---", "- a", "---"], 2));
        assert!(!in_front_matter(["---", "- a", "- b"], 1));
        assert!(!in_front_matter(["- a"], 0));
        let fm = |n: usize| -> Vec<&str> {
            std::iter::once("---")
                .chain(std::iter::repeat_n("- a", n))
                .chain(["---"])
                .collect()
        };
        assert!(in_front_matter(fm(999), 999), "closed in time");
        assert!(!in_front_matter(fm(1000), 1), "closed too late");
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
        ) {
            let line = format!("{prefix}{body}");
            let caret = at.min(line.len());
            let start = before.len();
            let eol = if crlf { "\r\n" } else { "\n" };
            if let Some(out) = enter(&line, start, start + caret, start + caret, eol) {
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
