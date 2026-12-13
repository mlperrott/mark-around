//! Find and Replace in one Document (PRD 4.3): every match of a `Query` in
//! a text, as byte ranges of it, and what a replacement becomes at one.
//!
//! The text searched is the Document's raw Markdown, whatever its View
//! Mode, and the `Query` is the one Folder search builds
//! (`fulltext::Query`, its `QueryOptions` saying Match Case, Whole Word and
//! Regex), so a pattern means the same in both. Matches never span lines.
//!
//! Rules every match here keeps:
//!
//! - **Never empty.** A regular expression that can match nothing (`^`,
//!   `$`, `a*`) gives only its non-empty matches: `^` finds nothing, `a*`
//!   finds each run of `a`. As VS Code skips empty matches when going to
//!   the next one, an empty match is never shown, gone to or replaced, so
//!   Replace All cannot insert text between every character, and walking
//!   the matches always moves.
//! - **Never a line ending.** `\s`, `\W` and `[^x]` match a CR; a match
//!   ending in the CR of a CRLF is cut before it, and dropped if nothing
//!   is left, so replacing it never splits a line ending.
//! - **On char boundaries**, as every offset into the text must be; a
//!   match that is not (none should be) is dropped.
//!
//! The functions block for as long as the text takes to scan (a few
//! milliseconds a megabyte): a caller searching as the user types runs
//! `find_all_until` off the UI thread and cancels it when the query or the
//! text changes.

use crate::fulltext::{Query, QueryOptions};
use grep_matcher::{Captures as _, Matcher as _};
use grep_regex::RegexMatcher;
use std::borrow::Cow;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};

/// The most matches Find lists and counts; more show as "10,000+".
pub const MAX_MATCHES: usize = 10_000;

/// Every match of `query` in `text`, in order, at most `limit` of them (ask
/// for one more than shown to know there were more).
pub fn find_all(query: &Query, text: &str, limit: usize) -> Vec<Range<usize>> {
    find_all_until(query, text, limit, &AtomicBool::new(false)).unwrap_or_default()
}

/// `find_all`, stopping at the next match once `cancel` is set: `None` if
/// it was.
pub fn find_all_until(
    query: &Query,
    text: &str,
    limit: usize,
    cancel: &AtomicBool,
) -> Option<Vec<Range<usize>>> {
    let mut out = vec![];
    if limit > 0 {
        // Searching a slice fails only if the closure does, and it never
        // does.
        let _ = query.matcher.find_iter(text.as_bytes(), |m| {
            if cancel.load(Ordering::Relaxed) {
                return false;
            }
            if let Some(r) = kept(text, m.start()..m.end()) {
                out.push(r);
            }
            out.len() < limit
        });
    }
    (!cancel.load(Ordering::Relaxed)).then_some(out)
}

/// The first match of `query` in `text` that starts at or after `from`,
/// with the text before `from` still read for context (`\b`, `^`, Whole
/// Word). `None` past the end, or inside a char.
pub fn find_at(query: &Query, text: &str, from: usize) -> Option<Range<usize>> {
    if !text.is_char_boundary(from) {
        return None;
    }
    let mut found = None;
    let _ = query.matcher.find_iter_at(text.as_bytes(), from, |m| {
        found = kept(text, m.start()..m.end());
        found.is_none()
    });
    found
}

/// `range` is a match of `query` in `text` as it is now: the check before
/// a match found earlier is used, as the text may have changed since.
pub fn is_match(query: &Query, text: &str, range: &Range<usize>) -> bool {
    find_at(query, text, range.start).as_ref() == Some(range)
}

/// A match as kept: cut before the CR of a CRLF, never empty, on char
/// boundaries.
fn kept(text: &str, mut r: Range<usize>) -> Option<Range<usize>> {
    let b = text.as_bytes();
    if r.end > r.start && b.get(r.end - 1) == Some(&b'\r') && b.get(r.end) == Some(&b'\n') {
        r.end -= 1;
    }
    (r.start < r.end && text.is_char_boundary(r.start) && text.is_char_boundary(r.end)).then_some(r)
}

/// What `replacement` becomes in place of the match `at` of `query` in
/// `text`. Without Regex it is literal. With Regex, `$1` (or `${1}`) is
/// what the match's group 1 matched, `$name` or `${name}` what the group
/// named `name` did, `$0` the whole match, and `$$` a `$`. After a bare
/// `$`, a name is the longest run of ASCII letters, digits and `_` (so
/// `$1a` names group `1a`: write `${1}a`; `$1é` is group 1, then `é`), as
/// the regex crate reads it; in braces it may hold any Unicode letters and
/// digits, as the names the pattern gives its groups may (`${café}` for
/// `(?<café>…)`). A group that does not exist, or did not take part, gives
/// nothing; a `$` that starts no name is itself. A group's text stops at
/// the match's end (never a CR the match was cut before).
///
/// `None` when `at` is not a match of `query` in `text` (out of it, empty,
/// or inside a char included).
pub fn expand(query: &Query, text: &str, at: &Range<usize>, replacement: &str) -> Option<String> {
    if !(at.start < at.end
        && at.end <= text.len()
        && text.is_char_boundary(at.start)
        && text.is_char_boundary(at.end))
    {
        return None;
    }
    let QueryOptions { regex, .. } = query.options();
    if !regex || !replacement.contains('$') {
        return is_match(query, text, at).then(|| replacement.to_string());
    }
    let mut caps = query.matcher.new_captures().ok()?;
    expand_groups(&query.matcher, &mut caps, text, at, replacement)
}

/// `expand` at many matches, all found in one text by `find_all` and not
/// checked again: a literal replacement is the same text at each, and
/// groups are read with one buffer for them all.
pub struct Expander<'q> {
    query: &'q Query,
    replacement: &'q str,
    /// For a replacement with groups to expand.
    caps: Option<<RegexMatcher as grep_matcher::Matcher>::Captures>,
}

impl<'q> Expander<'q> {
    pub fn new(query: &'q Query, replacement: &'q str) -> Self {
        let caps = (query.options().regex && replacement.contains('$'))
            .then(|| query.matcher.new_captures().ok())
            .flatten();
        Self {
            query,
            replacement,
            caps,
        }
    }

    /// What the replacement becomes at `at`, a match `find_all` found in
    /// `text` (as `expand`, but not checked unless groups are read).
    pub fn at(&mut self, text: &str, at: &Range<usize>) -> Option<Cow<'q, str>> {
        match &mut self.caps {
            None => Some(Cow::Borrowed(self.replacement)),
            Some(caps) => {
                if !(at.start < at.end && at.end <= text.len()) {
                    return None;
                }
                expand_groups(&self.query.matcher, caps, text, at, self.replacement).map(Cow::Owned)
            }
        }
    }
}

/// `replacement` with its groups read at the match `at` of `m` in `text`,
/// in `caps`. `None` if `at` is not a match there.
fn expand_groups(
    m: &RegexMatcher,
    caps: &mut <RegexMatcher as grep_matcher::Matcher>::Captures,
    text: &str,
    at: &Range<usize>,
    replacement: &str,
) -> Option<String> {
    if !m.captures_at(text.as_bytes(), at.start, caps).ok()? {
        return None;
    }
    let whole = caps.get(0)?;
    if kept(text, whole.start()..whole.end()).as_ref() != Some(at) {
        return None;
    }
    let caps = &*caps;
    let group = |name: &str| -> Option<Range<usize>> {
        let i = match name.parse::<usize>() {
            Ok(i) => i,
            Err(_) => m.capture_index(name)?,
        };
        let g = caps.get(i)?;
        let r = g.start().max(at.start)..g.end().min(at.end);
        (r.start <= r.end).then_some(r)
    };
    Some(interpolate(replacement, |name| {
        group(name).and_then(|r| text.get(r))
    }))
}

/// `replacement` with each `$name`, `${name}` and `$$` read as `expand`
/// says, `group` giving a named or numbered group's text.
fn interpolate<'t>(replacement: &str, group: impl Fn(&str) -> Option<&'t str>) -> String {
    let is_name = |c: char| c == '_' || c.is_alphanumeric();
    let is_bare_name = |c: char| c == '_' || c.is_ascii_alphanumeric();
    let mut out = String::with_capacity(replacement.len());
    let mut rest = replacement;
    while let Some(i) = rest.find('$') {
        out.push_str(rest.get(..i).unwrap_or_default());
        let after = rest.get(i + 1..).unwrap_or_default();
        if let Some(more) = after.strip_prefix('$') {
            out.push('$');
            rest = more;
        } else if let Some((name, more)) = after
            .strip_prefix('{')
            .and_then(|b| b.split_once('}'))
            .filter(|(n, _)| !n.is_empty() && n.chars().all(is_name))
        {
            out.push_str(group(name).unwrap_or_default());
            rest = more;
        } else {
            let n = after
                .find(|c: char| !is_bare_name(c))
                .unwrap_or(after.len());
            match (after.get(..n), after.get(n..)) {
                (Some(name), Some(more)) if !name.is_empty() => {
                    out.push_str(group(name).unwrap_or_default());
                    rest = more;
                }
                _ => {
                    out.push('$');
                    rest = after;
                }
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;

    fn q(s: &str, match_case: bool, whole_word: bool, regex: bool) -> Query {
        Query::with_spaces(
            s,
            QueryOptions {
                match_case,
                regex,
                whole_word,
            },
        )
        .unwrap()
        .unwrap()
    }

    const NONE: Vec<Range<usize>> = Vec::new();

    fn plain(s: &str) -> Query {
        q(s, false, false, false)
    }

    fn re(s: &str) -> Query {
        q(s, true, false, true)
    }

    fn texts<'t>(text: &'t str, found: &[Range<usize>]) -> Vec<&'t str> {
        found.iter().map(|r| &text[r.clone()]).collect()
    }

    #[test]
    fn literal_text_ignoring_case_unless_asked() {
        let text = "Todo: (a+b)* TODO todo\n";
        let all = find_all(&plain("todo"), text, 100);
        assert_eq!(texts(text, &all), ["Todo", "TODO", "todo"]);
        assert_eq!(all[0], 0..4);
        // Not a regular expression.
        assert_eq!(
            texts(text, &find_all(&plain("(a+b)*"), text, 9)),
            ["(a+b)*"]
        );
        let cased = find_all(&q("TODO", true, false, false), text, 9);
        assert_eq!(texts(text, &cased), ["TODO"]);
        // Unicode simple case folding.
        let t = "ÉTÉ été Été\n";
        assert_eq!(find_all(&plain("été"), t, 9).len(), 3);
    }

    #[test]
    fn whole_word_uses_unicode_word_characters() {
        let text = "foo foo foo food café cafés naïve -2 x-2";
        let w = |s: &str| q(s, false, true, false);
        // Adjacent matches that share the space between them all count.
        assert_eq!(find_all(&w("foo"), text, 9).len(), 3);
        assert_eq!(texts(text, &find_all(&w("café"), text, 9)), ["café"]);
        assert_eq!(find_all(&w("caf"), text, 9), NONE);
        assert_eq!(find_all(&w("naïve"), text, 9).len(), 1);
        assert_eq!(find_all(&w("na"), text, 9), NONE, "ï is a word char");
        // A query that starts with a non-word char still matches as a word,
        // but not stuck to a word before it.
        let m = find_all(&w("-2"), text, 9);
        assert_eq!(m.len(), 1);
        assert_eq!(&text[m[0].clone()], "-2");
        assert_eq!(m[0].start, text.find(" -2").unwrap() + 1);
        // Regex and whole word together.
        let rw = q(r"f\w+", true, true, true);
        assert_eq!(
            texts(text, &find_all(&rw, text, 9)),
            ["foo", "foo", "foo", "food"]
        );
        // At the very start and end.
        assert_eq!(find_all(&w("x-2"), text, 9).len(), 1);
        assert_eq!(find_all(&w("foo"), "foo", 9), vec![0..3]);
    }

    #[test]
    fn regular_expressions_and_a_bad_one() {
        let text = "a1 b22 c333\n";
        assert_eq!(
            texts(text, &find_all(&re(r"\d+"), text, 9)),
            ["1", "22", "333"]
        );
        let bad = Query::with_spaces(
            "(unclosed",
            QueryOptions {
                regex: true,
                ..Default::default()
            },
        );
        assert!(matches!(
            bad,
            Err(crate::fulltext::QueryError::Invalid(ref why)) if !why.is_empty()
        ));
        // A match never crosses a line.
        assert_eq!(
            texts("ab\ncd\n", &find_all(&re(r"b\W*c"), "ab\ncd\n", 9)),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn empty_matches_are_never_matches() {
        let text = "aab\nb\naaa\n";
        assert_eq!(find_all(&re("^"), text, 99), NONE);
        assert_eq!(find_all(&re("$"), text, 99), NONE);
        assert_eq!(find_all(&re(r"\b"), text, 99), NONE);
        assert_eq!(texts(text, &find_all(&re("a*"), text, 99)), ["aa", "aaa"]);
        // `find_at` skips them too, and moves on.
        assert_eq!(find_at(&re("a*"), text, 2), Some(6..9));
        assert_eq!(find_at(&re("x*"), text, 0), None);
    }

    #[test]
    fn spaces_alone_are_a_query_but_nothing_is_not() {
        let text = "a  b \n";
        assert_eq!(find_all(&plain("  "), text, 9), vec![1..3]);
        assert_eq!(find_all(&plain(" "), text, 9).len(), 3);
        assert!(Query::with_spaces("", QueryOptions::default())
            .unwrap()
            .is_none());
        assert!(Query::with_spaces("\nx", QueryOptions::default())
            .unwrap()
            .is_none());
    }

    #[test]
    fn multi_byte_text_gives_char_boundaries() {
        let text = "日本語のテキスト、日本。🎉x🎉\n";
        let all = find_all(&plain("日本"), text, 9);
        assert_eq!(all, vec![0..6, 27..33]);
        for r in &all {
            assert!(text.is_char_boundary(r.start) && text.is_char_boundary(r.end));
        }
        // `.` is a char, never a byte of one.
        let dots = find_all(&re("."), "é🎉", 9);
        assert_eq!(dots, vec![0..2, 2..6]);
        // Inside a char, nothing is looked for.
        assert_eq!(find_at(&plain("本"), text, 1), None);
        assert_eq!(find_at(&plain("本"), text, 3), Some(3..6));
    }

    #[test]
    fn crlf_line_endings_stay_whole() {
        let text = "one  \r\ntwo\r\n\r\nthree\r\n";
        // `$` before a CRLF, and `.` never takes the CR.
        assert_eq!(texts(text, &find_all(&re("o$"), text, 9)), ["o"]);
        assert_eq!(
            texts(text, &find_all(&re(".+"), text, 9)),
            ["one  ", "two", "three"]
        );
        // `\s` would take the CR: it is cut off, and a match of only a CR
        // is no match.
        let ws = find_all(&re(r"\s+"), text, 9);
        assert_eq!(texts(text, &ws), ["  "]);
        assert!(ws.iter().all(|r| !text[r.clone()].contains('\r')));
        assert_eq!(find_all(&re(r"[^x]$"), "a\r\n", 9), vec![0..1]);
        let replaced = expand(&re(r"(\s+)"), text, &(3..5), "<$1>").unwrap();
        assert_eq!(replaced, "<  >", "a group stops at the match's end");
    }

    #[test]
    fn the_cap_stops_the_search() {
        let text = "x ".repeat(50);
        assert_eq!(find_all(&plain("x"), &text, 10).len(), 10);
        assert_eq!(find_all(&plain("x"), &text, 0).len(), 0);
        assert_eq!(find_all(&plain("x"), &text, 1000).len(), 50);
        let big = "ab".repeat(MAX_MATCHES * 2);
        assert_eq!(
            find_all(&plain("a"), &big, MAX_MATCHES + 1).len(),
            MAX_MATCHES + 1
        );
    }

    #[test]
    fn a_cancelled_search_says_so() {
        let stop = AtomicBool::new(true);
        assert_eq!(find_all_until(&plain("a"), "aaa", 9, &stop), None);
        let go = AtomicBool::new(false);
        assert_eq!(
            find_all_until(&plain("a"), "aaa", 9, &go).map(|v| v.len()),
            Some(3)
        );
    }

    #[test]
    fn groups_expand_in_regex_mode_only() {
        let text = "2024-12-13 and 1999-01-02\n";
        let date = re(r"(\d{4})-(?P<m>\d\d)-(?<d>\d\d)");
        let at = find_all(&date, text, 9);
        assert_eq!(at.len(), 2);
        let x = |r: &str| expand(&date, text, &at[0], r).unwrap();
        assert_eq!(x("$3"), "13", "named groups are numbered too");
        assert_eq!(x("${d}/${m}/$1"), "13/12/2024");
        assert_eq!(x("$d.$m"), "13.12");
        assert_eq!(x("$0!"), "2024-12-13!");
        assert_eq!(x("$$1 costs $$"), "$1 costs $");
        assert_eq!(x("${1}x $1x"), "2024x ", "`$1x` names group `1x`");
        assert_eq!(x("$9 $nope ${nope}"), "  ", "no such group: nothing");
        assert_eq!(x("$ ${} $-"), "$ ${} $-", "a `$` naming nothing stays");
        assert_eq!(x("ends with $"), "ends with $");
        assert_eq!(expand(&date, text, &at[1], "$1").unwrap(), "1999");
        // Literal without Regex.
        let lit = plain("2024");
        assert_eq!(expand(&lit, text, &(0..4), "$1 $$").unwrap(), "$1 $$");
        // Not a match there (any more): nothing.
        assert_eq!(expand(&date, text, &(1..11), "$1"), None);
        assert_eq!(expand(&lit, text, &(5..9), "x"), None);
    }

    #[test]
    fn expand_refuses_ranges_that_are_no_match() {
        let text = "aé b\n";
        for query in [re(r"(a)"), re("a"), plain("a")] {
            for with in ["$1", "x"] {
                assert_eq!(expand(&query, text, &(99..100), with), None);
                let inverted = Range { start: 2, end: 1 };
                assert_eq!(expand(&query, text, &inverted, with), None);
                assert_eq!(expand(&query, text, &(0..0), with), None);
                assert_eq!(expand(&query, text, &(text.len()..text.len()), with), None);
                // Inside the `é`.
                assert_eq!(expand(&query, text, &(2..3), with), None);
                assert_eq!(expand(&query, text, &(0..2), with), None);
            }
        }
        assert_eq!(expand(&re(r"(a)"), text, &(0..1), "<$1>").unwrap(), "<a>");
    }

    #[test]
    fn group_names_may_be_unicode_words() {
        let text = "x café y\n";
        let query = re(r"(?<café>caf.)");
        let at = find_all(&query, text, 9);
        assert_eq!(at.len(), 1);
        assert_eq!(expand(&query, text, &at[0], "[${café}]").unwrap(), "[café]");
        // A bare name is ASCII, as the regex crate reads it: `$1é` is
        // group 1, then `é`.
        assert_eq!(expand(&query, text, &at[0], "[$café]").unwrap(), "[é]");
        let date = re(r"(\d{4})");
        let at = find_all(&date, "2024\n", 9);
        assert_eq!(expand(&date, "2024\n", &at[0], "$1é").unwrap(), "2024é");
    }

    /// The Expander gives what `expand` does at every match found.
    #[test]
    fn the_expander_is_expand_at_each_match() {
        let text = "2024-12-13 and 1999-01-02, x\r\n";
        for (query, with) in [
            (re(r"(\d{4})-(?P<m>\d\d)"), "$m/$1 $$"),
            (re(r"\d+"), "#"),
            (plain("and"), "$1 &"),
            (re(r"\s+"), "<$0>"),
        ] {
            let mut x = Expander::new(&query, with);
            for at in find_all(&query, text, 99) {
                assert_eq!(
                    x.at(text, &at).map(|c| c.into_owned()),
                    expand(&query, text, &at, with),
                    "{with} at {at:?}"
                );
            }
        }
    }

    #[test]
    fn groups_with_whole_word_keep_their_numbers() {
        let text = "ab cab abc ab\n";
        let w = q(r"(a)(b)", true, true, true);
        let at = find_all(&w, text, 9);
        assert_eq!(at, vec![0..2, 11..13]);
        assert_eq!(expand(&w, text, &at[1], "$2$1").unwrap(), "ba");
        assert_eq!(expand(&w, text, &at[0], "[$0]").unwrap(), "[ab]");
    }

    #[test]
    fn a_match_is_checked_against_the_text_now() {
        let query = plain("cat");
        assert!(is_match(&query, "a cat", &(2..5)));
        assert!(!is_match(&query, "a cot", &(2..5)));
        assert!(!is_match(&query, "a cat", &(1..5)));
        assert!(!is_match(&query, "a cat", &(2..9)));
        assert!(!is_match(&query, "a cat", &(99..100)));
        // Whole Word reads the text before the match.
        let w = q("cat", false, true, false);
        assert!(!is_match(&w, "scat", &(1..4)));
    }
}
