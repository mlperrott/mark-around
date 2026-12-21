//! The Alert command (PRD 4.5): a GitHub alert, `> [!NOTE]` on a line of
//! its own above quoted text, as minimal text edits (ADR-0002).
//!
//! Apart from `commands`, whose commands never add or remove a line break:
//! an alert's marker is a line, so this one does, with the Document's own
//! line ending.

use crate::commands::{anatomy, lines, map, span, Line, Outcome, TextEdit};
use crate::decorate::Alert;
use std::ops::Range;

/// The lines `alert` needs around the selected ones: `first..=last`, the
/// selected lines, widened to the whole quote they are in, if any, and one
/// line more on each side. `line` gives a line's text, and there are
/// `count` lines.
pub fn context(
    first: usize,
    last: usize,
    count: usize,
    line: impl Fn(usize) -> String,
) -> Range<usize> {
    let quoted = |l: usize| is_quoted(&line(l));
    let mut from = first;
    while from > 0 && quoted(from) {
        from -= 1;
    }
    let mut to = last;
    while to + 1 < count && quoted(to) {
        to += 1;
    }
    // One line more on each side, unless the walk already took it.
    if from == first {
        from = from.saturating_sub(1);
    }
    if to == last {
        to = (to + 1).min(count.saturating_sub(1));
    }
    from..to + 1
}

fn is_quoted(line: &str) -> bool {
    anatomy(line).quote_end > 0
}

/// The alert a quote starting with `line` is, and where in the line its
/// `[!KIND]` is. GitHub's rule: the marker is alone on its line.
fn marker(line: &str) -> Option<(Alert, Range<usize>)> {
    let gt = line.find('>')?;
    let rest = line.get(gt + 1..)?;
    let word = rest.trim();
    let kind = word.strip_prefix("[!")?.strip_suffix(']')?;
    let kind = Alert::ALL
        .into_iter()
        .find(|k| k.keyword().eq_ignore_ascii_case(kind))?;
    let at = gt + 1 + (rest.len() - rest.trim_start().len());
    Some((kind, at..at + word.len()))
}

/// Make the selected lines an alert of `kind`:
///
/// - plain lines become its text, apart from any quote next to them;
/// - a quote becomes the alert, whole; an alert of another kind changes
///   kind; and one of this kind goes back to a plain quote;
/// - a blank line starts an empty alert with the caret in its text.
///
/// `region` is the whole lines `context` asks for, without the last one's
/// terminator, starting at Document offset `base`; `newline` is the
/// Document's line ending. `None` as for `commands::apply`.
pub fn alert(
    kind: Alert,
    region: &str,
    base: usize,
    anchor: usize,
    caret: usize,
    newline: &str,
) -> Option<Outcome> {
    let sel = anchor.min(caret)..anchor.max(caret);
    let ok = |o: usize| o >= base && region.is_char_boundary(o - base);
    if base.checked_add(region.len() + 1).is_none() || !ok(sel.start) || !ok(sel.end) {
        return None;
    }
    let all = lines(region, base, &(base..base + region.len()));
    let touched = lines(region, base, &sel);
    let chosen = match span(&touched) {
        // Only blank lines: the alert goes on the first.
        [] => touched.get(..1)?,
        some => some,
    };
    let (first, last) = (chosen.first()?.start, chosen.last()?.start);
    let first = all.iter().position(|l| l.start == first)?;
    let last = all.iter().position(|l| l.start == last)?;
    let quoted = chosen
        .iter()
        .filter(|l| !l.is_blank())
        .all(|l| is_quoted(l.text))
        && !chosen.iter().all(Line::is_blank);
    let (edits, tail) = if quoted {
        (convert(kind, &all, first, last, newline), None)
    } else {
        quote(kind, &all, first, last, newline)
    };
    // What was inserted before the text stays out of the selection, so the
    // text itself is what is typed over or formatted next.
    let at = |p: usize| {
        // Past the line break after the text, too, if it is after it.
        let after = tail.as_ref().filter(|t| p > t.range.start);
        map(&edits, p, true) + after.map_or(0, |t| t.text.len())
    };
    let (anchor, caret) = (at(anchor), at(caret));
    let edits: Vec<TextEdit> = edits.into_iter().chain(tail).collect();
    (!edits.is_empty()).then_some(Outcome {
        edits,
        anchor,
        caret,
    })
}

/// Quote `all[first..=last]` under a new marker line. The second value is
/// the line break after it, where a quote follows that it must not join.
fn quote(
    kind: Alert,
    all: &[Line],
    first: usize,
    last: usize,
    newline: &str,
) -> (Vec<TextEdit>, Option<TextEdit>) {
    let insert = |at: usize, text: String| TextEdit {
        range: at..at,
        text,
    };
    let mut edits = vec![];
    for (i, l) in all.iter().enumerate().take(last + 1).skip(first) {
        let mut text = String::new();
        if i == first {
            // Right under a quote, the marker would only be its next line.
            if first
                .checked_sub(1)
                .is_some_and(|p| all.get(p).is_some_and(|l| is_quoted(l.text)))
            {
                text.push_str(newline);
            }
            text.push_str(&format!("> [!{}]{newline}", kind.keyword()));
        }
        // An inner blank line has no space after its `>`.
        text.push_str(if l.is_blank() && i != first {
            ">"
        } else {
            "> "
        });
        edits.push(insert(l.start, text));
    }
    let tail = all
        .get(last)
        .filter(|_| all.get(last + 1).is_some_and(|l| is_quoted(l.text)))
        .map(|l| insert(l.end(), newline.to_string()));
    (edits, tail)
}

/// Make each quote that `all[first..=last]` touches an alert of `kind`, or
/// plain quotes if all of them are that already.
fn convert(kind: Alert, all: &[Line], first: usize, last: usize, newline: &str) -> Vec<TextEdit> {
    let quoted = |i: usize| all.get(i).is_some_and(|l| is_quoted(l.text));
    let mut starts = vec![];
    let mut i = first;
    while i > 0 && quoted(i - 1) {
        i -= 1;
    }
    let mut before = false;
    for at in i..=last {
        let now = quoted(at);
        if now && !before {
            starts.push(at);
        }
        before = now;
    }
    let heads: Vec<_> = starts
        .into_iter()
        .filter_map(|i| all.get(i).map(|l| (i, l, marker(l.text))))
        .collect();
    let off = heads
        .iter()
        .all(|(_, _, m)| m.as_ref().is_some_and(|(k, _)| *k == kind));
    let mut edits = vec![];
    for (i, l, m) in heads {
        match m {
            Some((_, word)) if off => {
                // The marker's line goes; alone in its quote, only the
                // marker does, or the quote would go with it.
                let range = match all.get(i + 1).filter(|n| is_quoted(n.text)) {
                    Some(next) => l.start..next.start,
                    None => l.start + word.start..l.start + word.end,
                };
                edits.push(TextEdit {
                    range,
                    text: String::new(),
                });
            }
            Some((k, word)) if k != kind => edits.push(TextEdit {
                range: l.start + word.start + 2..l.start + word.end - 1,
                text: kind.keyword().to_string(),
            }),
            Some(_) => {}
            None => {
                // Indented as the quote is, or it would leave the list item
                // the quote is in.
                let lead = l.text.find('>').and_then(|gt| l.text.get(..gt));
                edits.push(TextEdit {
                    range: l.start..l.start,
                    text: format!("{}> [!{}]{newline}", lead.unwrap_or(""), kind.keyword()),
                });
            }
        }
    }
    edits
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;
    use crate::decorate::{self, Style};
    use proptest::prelude::*;

    /// Run on `marked`, whose selection is `{`..`}` or a caret `|`, with
    /// the context the app gives, and mark the result the same way.
    fn run(kind: Alert, marked: &str) -> String {
        let (mut text, mut sel) = (String::new(), vec![]);
        for c in marked.chars() {
            match c {
                '{' | '}' => sel.push(text.len()),
                '|' => sel.extend([text.len(); 2]),
                c => text.push(c),
            }
        }
        let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let Some((mut new, a, c)) = run_on(kind, &text, sel[0], sel[1], newline) else {
            return marked.to_string();
        };
        if a == c {
            new.insert(c, '|');
        } else {
            new.insert(c, '}');
            new.insert(a, '{');
        }
        new
    }

    fn run_on(
        kind: Alert,
        text: &str,
        a: usize,
        c: usize,
        newline: &str,
    ) -> Option<(String, usize, usize)> {
        let raw: Vec<&str> = text.split('\n').collect();
        let line_of = |o: usize| text[..o].matches('\n').count();
        let of = |l: usize| raw[l].trim_end_matches('\r').to_string();
        let ctx = context(line_of(a.min(c)), line_of(a.max(c)), raw.len(), of);
        let start: usize = raw[..ctx.start].iter().map(|l| l.len() + 1).sum();
        let region = raw[ctx].join("\n");
        let region = region.strip_suffix('\r').unwrap_or(&region);
        let out = alert(kind, region, start, a, c, newline)?;
        let (range, with) = out.splice(region, start).expect("ordered edits");
        let mut new = text.to_string();
        new.replace_range(range, &with);
        Some((new, out.anchor, out.caret))
    }

    #[test]
    fn plain_lines_become_an_alert() {
        let note = |t: &str| run(Alert::Note, t);
        assert_eq!(note("wo|rd"), "> [!NOTE]\n> wo|rd");
        assert_eq!(note("|word\n"), "> [!NOTE]\n> |word\n");
        assert_eq!(
            note("top\n\n{one\n\ntwo}\n\nend"),
            "top\n\n> [!NOTE]\n> {one\n>\n> two}\n\nend"
        );
        // The line ending is the Document's.
        assert_eq!(note("a\r\n\r\nb|\r\n"), "a\r\n\r\n> [!NOTE]\r\n> b|\r\n");
    }

    #[test]
    fn a_blank_line_starts_an_empty_alert() {
        let tip = |t: &str| run(Alert::Tip, t);
        assert_eq!(tip("|"), "> [!TIP]\n> |");
        assert_eq!(tip("a\n\n|\n\nb"), "a\n\n> [!TIP]\n> |\n\nb");
    }

    #[test]
    fn a_quote_becomes_an_alert_changes_kind_and_comes_back() {
        // The whole quote, from a caret on any of its lines.
        let quote = "p\n\n> one\n> t|wo\n> three\n\nq";
        let warning = "p\n\n> [!WARNING]\n> one\n> t|wo\n> three\n\nq";
        assert_eq!(run(Alert::Warning, quote), warning);
        assert_eq!(
            run(Alert::Tip, warning),
            "p\n\n> [!TIP]\n> one\n> t|wo\n> three\n\nq"
        );
        assert_eq!(run(Alert::Warning, warning), quote);
        // Written in lower case, and without the space.
        assert_eq!(run(Alert::Note, ">[!note]\n>a|"), ">a|");
        // With no text under it, the quote stays.
        assert_eq!(run(Alert::Note, "> [!NOTE]|"), "> |");
        // Text after the marker: GitHub shows a plain quote.
        assert_eq!(run(Alert::Note, "> [!NOTE] t|"), "> [!NOTE]\n> [!NOTE] t|");
    }

    /// Neon: the marker went in column 0, taking the quote out of its item.
    #[test]
    fn a_quote_in_a_list_item_stays_in_it() {
        let quote = "- item\n\n  > te|xt\n  > more\n";
        let note = "- item\n\n  > [!NOTE]\n  > te|xt\n  > more\n";
        assert_eq!(run(Alert::Note, quote), note);
        assert_eq!(run(Alert::Note, note), quote);
    }

    /// Neon: a selection that reaches the next line, where a line break
    /// goes in between, ended inside its CRLF.
    #[test]
    fn a_selection_to_the_next_line_stays_on_a_boundary() {
        let text = "alpha\r\n> quoted\n";
        let (new, a, c) = run_on(Alert::Note, text, 0, 7, "\n").unwrap();
        assert_eq!(&new[a..c], "alpha\n\r\n");
        assert!(new[c..].starts_with("> quoted"));
    }

    #[test]
    fn an_alert_does_not_join_the_quotes_next_to_it() {
        assert_eq!(
            run(Alert::Note, "> q\n|\n> r"),
            "> q\n\n> [!NOTE]\n> |\n\n> r"
        );
        assert_eq!(run(Alert::Note, "> q\nla|zy"), "> q\n\n> [!NOTE]\n> la|zy");
    }

    #[test]
    fn every_quote_selected_becomes_an_alert() {
        let two = "{> a\n\n> [!TIP]\n> b}";
        assert_eq!(run(Alert::Note, two), "> [!NOTE]\n{> a\n\n> [!NOTE]\n> b}");
        // Plain text among them: one alert around it all.
        assert_eq!(run(Alert::Note, "{a\n\n> b}"), "> [!NOTE]\n> {a\n>\n> > b}");
    }

    proptest! {
        /// Plain text made an alert parses as one (pulldown-cmark, as the
        /// canvas draws it), and the same command then leaves the quote
        /// the Blockquote command would have made.
        #[test]
        fn plain_text_becomes_an_alert_and_a_quote_again(
            words in prop::collection::vec(prop::sample::select(vec!["alpha", "é", "日本"]), 1..5),
            crlf in any::<bool>(),
            a in 0usize..40, c in 0usize..40,
            kind in prop::sample::select(Alert::ALL.to_vec()),
        ) {
            let nl = if crlf { "\r\n" } else { "\n" };
            let text = words.join(nl);
            let snap = |o: usize| {
                let mut o = o.min(text.len());
                while !text.is_char_boundary(o) || text[..o].ends_with('\r') {
                    o -= 1;
                }
                o
            };
            let (once, a, c) = run_on(kind, &text, snap(a), snap(c), nl).expect("an alert");
            let d = decorate::decorate(&once, 0);
            prop_assert!(d.spans.iter().any(|s| s.style == Style::AlertLabel(kind)), "{:?}", once);
            prop_assert!(once.is_char_boundary(a) && once.is_char_boundary(c));
            prop_assert_eq!(once.matches('\n').count(), once.matches(nl).count());
            let (twice, _, _) = run_on(kind, &once, a, c, nl).expect("a quote");
            prop_assert_eq!(twice.replace("> ", ""), text);
        }

        /// Any text and selection: no panic, the selection stays in the
        /// text, and the line endings stay of one kind.
        #[test]
        fn never_breaks_the_text(
            parts in prop::collection::vec(prop::sample::select(vec![
                "> ", ">", "[!NOTE]", "[!tip]", "a", "é", " ", "\n", "\n", "- ", "    ", "```",
            ]), 0..24),
            crlf in any::<bool>(),
            a in 0usize..60, c in 0usize..60,
            kind in prop::sample::select(Alert::ALL.to_vec()),
        ) {
            let nl = if crlf { "\r\n" } else { "\n" };
            let text = parts.concat().replace('\n', nl);
            let snap = |o: usize| {
                let mut o = o.min(text.len());
                while !text.is_char_boundary(o) || text[..o].ends_with('\r') {
                    o -= 1;
                }
                o
            };
            let Some((new, a, c)) = run_on(kind, &text, snap(a), snap(c), nl) else {
                return Ok(());
            };
            prop_assert!(new.is_char_boundary(a) && new.is_char_boundary(c));
            prop_assert!(!new[..a].ends_with('\r') && !new[..c].ends_with('\r'));
            if crlf {
                prop_assert_eq!(new.matches('\n').count(), new.matches(nl).count());
            }
        }
    }
}
