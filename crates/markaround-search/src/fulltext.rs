//! Full-text search across a Folder's Markdown files (PRD 4.2), with
//! `ignore` and `grep-searcher` (PRD 5).
//!
//! A `Query` is plain text, matched case-insensitively (Unicode simple case
//! folding), never as a regular expression; only its first line counts.
//! `search_folder` walks the Folder as the Quick Switcher's index does
//! (`index::walker`: `.gitignore` and `.ignore` honoured, `.git` left out,
//! hidden files kept), in file-name order, and searches each `.md` file,
//! handing each file's matching lines to the caller as it goes, so results
//! can show while the rest of the Folder is searched. It stops at `limit`
//! lines in all (saying so), and as soon as `cancel` is set.
//!
//! What is searched is what the editor would hold: the file's text after
//! its BOM, or, for a Document already open (`open`, by canonical path),
//! the open text with its unsaved edits. Each match's `range` is a byte
//! range of that text, so for an open Document it is valid in its buffer
//! as it is; for any other, valid in the buffer a fresh open would make.
//! Files over `MAX_FILE_BYTES`, with a NUL byte (binary) or not UTF-8 are
//! skipped and counted, never searched in part.
//!
//! Lines are counted by `\n`, so a CRLF file numbers as an LF one does,
//! and the `\r` never reaches a preview.

use crate::index::{self, is_markdown};
use grep_matcher::Matcher as _;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{Searcher, SearcherBuilder, Sink, SinkMatch};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The most matching lines a search gives, across the Folder.
pub const MAX_RESULTS: usize = 200;
/// Larger files are skipped: not notes, and slow to search per keystroke.
pub const MAX_FILE_BYTES: u64 = 4 << 20;
/// The most chars a preview shows, past its `…` marks.
pub const PREVIEW_CHARS: usize = 100;
/// How many chars of a long line a preview keeps before its first match.
pub const PREVIEW_BEFORE: usize = 24;

const BOM: &str = "\u{FEFF}";

/// What to look for.
#[derive(Debug, Clone)]
pub struct Query {
    text: String,
    matcher: RegexMatcher,
}

impl Query {
    /// Plain text, ignoring case. `None` if there is nothing to look for
    /// (empty or only spaces); only the first line is used.
    pub fn new(text: &str) -> Option<Self> {
        let text = text.lines().next().unwrap_or_default();
        if text.trim().is_empty() {
            return None;
        }
        let matcher = RegexMatcherBuilder::new()
            .fixed_strings(true)
            .case_insensitive(true)
            .line_terminator(Some(b'\n'))
            .build(text)
            .ok()?;
        Some(Self {
            text: text.to_string(),
            matcher,
        })
    }

    pub fn text(&self) -> &str {
        &self.text
    }
}

/// One line with a match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineMatch {
    /// The line's index, from 0, counting `\n`.
    pub line: usize,
    /// The line's first match, as a byte range of the text searched.
    pub range: Range<usize>,
    /// The text `range` covers, so a caller can check that its copy of the
    /// text still holds it there.
    pub matched: String,
    /// The line, cut on char boundaries to about `PREVIEW_CHARS` around its
    /// first match, with `…` where it was cut, leading spaces dropped and
    /// control chars (tabs) shown as spaces.
    pub preview: String,
    /// The matches shown in `preview`, as byte ranges of it.
    pub marked: Vec<Range<usize>>,
}

/// A file's matching lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileHits {
    /// The file as reached through the Folder (what opens).
    pub path: PathBuf,
    /// The path relative to the Folder, `/`-separated.
    pub rel: String,
    /// In line order; never empty.
    pub lines: Vec<LineMatch>,
}

/// How a whole-Folder search went.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    /// Files with a match.
    pub files: usize,
    /// Matching lines given.
    pub lines: usize,
    /// There were more matching lines than the limit.
    pub truncated: bool,
    /// Markdown files not searched: too large, binary, not UTF-8 or
    /// unreadable.
    pub skipped: usize,
}

/// The lines of `text` that match, at most `limit` of them.
pub fn search_text(query: &Query, text: &str, limit: usize) -> Vec<LineMatch> {
    search_cancellable(&mut searcher(), query, text, limit, &AtomicBool::new(false))
}

fn search_cancellable(
    searcher: &mut Searcher,
    query: &Query,
    text: &str,
    limit: usize,
    cancel: &AtomicBool,
) -> Vec<LineMatch> {
    let mut sink = Collect {
        query,
        text,
        limit,
        cancel,
        out: vec![],
    };
    if limit > 0 {
        // Searching a `&str` fails only if the sink does, and it never does.
        let _ = searcher.search_slice(&query.matcher, text.as_bytes(), &mut sink);
    }
    sink.out
}

/// One per Folder search: each holds a buffer, not to be made per file.
fn searcher() -> Searcher {
    // No binary detection: a file with a NUL is skipped before this.
    SearcherBuilder::new().line_number(true).build()
}

struct Collect<'a> {
    query: &'a Query,
    text: &'a str,
    limit: usize,
    cancel: &'a AtomicBool,
    out: Vec<LineMatch>,
}

impl Sink for Collect<'_> {
    type Error = std::io::Error;

    fn matched(&mut self, _: &Searcher, m: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        if self.cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let start = usize::try_from(m.absolute_byte_offset()).unwrap_or(usize::MAX);
        let Some(line) = self.text.get(start..start.saturating_add(m.bytes().len())) else {
            return Ok(true);
        };
        let line = line.trim_end_matches(['\n', '\r']);
        let Ok(Some(first)) = self.query.matcher.find(line.as_bytes()) else {
            return Ok(true);
        };
        let first = first.start()..first.end();
        let Some(matched) = line.get(first.clone()) else {
            return Ok(true);
        };
        let (preview, marked) = preview(&self.query.matcher, line, first.clone());
        let number = m.line_number().map_or(0, |n| n.saturating_sub(1));
        self.out.push(LineMatch {
            line: usize::try_from(number).unwrap_or(usize::MAX),
            range: start + first.start..start + first.end,
            matched: matched.to_string(),
            preview,
            marked,
        });
        Ok(self.out.len() < self.limit)
    }
}

/// `line` (without its terminator) cut to about `PREVIEW_CHARS` chars
/// around its `first` match (a byte range on char boundaries), and the
/// matches wholly shown, as byte ranges of the preview. Only the preview's
/// part of the line is searched and walked, however long the line is.
fn preview(matcher: &RegexMatcher, line: &str, first: Range<usize>) -> (String, Vec<Range<usize>>) {
    // Leading indentation says nothing, unless the match is in it.
    let indent = line.len() - line.trim_start().len();
    let mut from = indent.min(first.start);
    // Keep `PREVIEW_BEFORE` chars before the match, stepping back from it.
    let mut back = line
        .get(from..first.start)
        .unwrap_or_default()
        .char_indices()
        .rev();
    let mut cut_before = false;
    if let Some((i, _)) = back.nth(PREVIEW_BEFORE.saturating_sub(1)) {
        if back.next().is_some() {
            from += i;
            cut_before = true;
        }
    }
    let rest = line.get(from..).unwrap_or_default();
    let to = rest
        .char_indices()
        .nth(PREVIEW_CHARS)
        .map_or(line.len(), |(i, _)| from + i);
    let cut_after = to < line.len();
    let mut out = String::new();
    if cut_before {
        out.push('…');
    }
    let shift = out.len();
    // Control chars are one byte each: offsets stay as they are.
    out.extend(line.get(from..to).unwrap_or_default().chars().map(|c| {
        if c.is_ascii_control() {
            ' '
        } else {
            c
        }
    }));
    if cut_after {
        out.push('…');
    }
    // The matches from the first on, in the shown part only: one cut off
    // at `to` is not found, as it is not wholly shown.
    let mut marked = vec![];
    let shown = line.as_bytes().get(..to).unwrap_or_default();
    let _ = matcher.find_iter_at(shown, first.start, |r| {
        if r.start() < r.end() {
            marked.push(r.start() - from + shift..r.end() - from + shift);
        }
        true
    });
    (out, marked)
}

/// Search every Markdown file in the Folder at `root`, in file-name order,
/// calling `found` for each file with a match. `open` gives the text of a
/// Document already open, by canonical path, searched instead of the disk.
/// Blocking: call it off the UI thread. `None` if `cancel` was set.
pub fn search_folder(
    root: &Path,
    query: &Query,
    open: impl Fn(&Path) -> Option<Arc<str>>,
    limit: usize,
    cancel: &AtomicBool,
    mut found: impl FnMut(FileHits),
) -> Option<Summary> {
    let mut summary = Summary::default();
    // `open` is keyed by canonical path. Links are not followed into
    // directories, so below a canonical root only a linked file itself
    // needs resolving.
    let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut searcher = searcher();
    let walk = index::walker(root).sort_by_file_name(Ord::cmp).build();
    for entry in walk.filter_map(Result::ok) {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        if !index::is_file(&entry) || !is_markdown(entry.path()) {
            continue;
        }
        let path = entry.path();
        let key = if entry.path_is_symlink() {
            std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
        } else {
            match path.strip_prefix(root) {
                Ok(rel) => canonical_root.join(rel),
                Err(_) => path.to_path_buf(),
            }
        };
        let left = limit - summary.lines;
        // One more than fits, to know whether there were more.
        let lines = match open(&key) {
            Some(text) => search_cancellable(&mut searcher, query, &text, left + 1, cancel),
            None => match read(path) {
                Some(text) => search_cancellable(&mut searcher, query, &text, left + 1, cancel),
                None => {
                    summary.skipped += 1;
                    continue;
                }
            },
        };
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        if lines.is_empty() {
            continue;
        }
        let mut lines = lines;
        if lines.len() > left {
            lines.truncate(left);
            summary.truncated = true;
        }
        if !lines.is_empty() {
            summary.files += 1;
            summary.lines += lines.len();
            let rel = path
                .strip_prefix(root)
                .map(index::rel_string)
                .unwrap_or_default();
            found(FileHits {
                path: path.to_path_buf(),
                rel,
                lines,
            });
        }
        if summary.truncated {
            break;
        }
    }
    Some(summary)
}

/// A file's text as the editor would hold it (after its BOM); `None` if it
/// is too large, binary, not UTF-8 or unreadable.
fn read(path: &Path) -> Option<String> {
    if std::fs::metadata(path).ok()?.len() > MAX_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() as u64 > MAX_FILE_BYTES || bytes.contains(&0) {
        return None;
    }
    let mut text = String::from_utf8(bytes).ok()?;
    if text.starts_with(BOM) {
        text.drain(..BOM.len());
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;

    fn q(s: &str) -> Query {
        Query::new(s).unwrap()
    }

    fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for (f, text) in files {
            let p = d.path().join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        d
    }

    fn go(root: &Path, query: &str, limit: usize) -> (Vec<FileHits>, Summary) {
        let mut hits = vec![];
        let s = search_folder(
            root,
            &q(query),
            |_| None,
            limit,
            &AtomicBool::new(false),
            |h| hits.push(h),
        )
        .unwrap();
        (hits, s)
    }

    /// The marked parts of a preview, as text.
    fn marks(m: &LineMatch) -> Vec<&str> {
        m.marked
            .iter()
            .map(|r| m.preview.get(r.clone()).unwrap())
            .collect()
    }

    #[test]
    fn an_empty_query_looks_for_nothing() {
        assert!(Query::new("").is_none());
        assert!(Query::new("   ").is_none());
        assert_eq!(q("a\nb").text(), "a", "only the first line");
    }

    #[test]
    fn matches_plain_text_ignoring_case() {
        let text = "# Title\nSome TODO here\nnothing\n- todo: (a+b)*\n";
        let m = search_text(&q("todo"), text, 10);
        assert_eq!(m.iter().map(|m| m.line).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(m[0].matched, "TODO");
        assert_eq!(text.get(m[0].range.clone()), Some("TODO"));
        // Not a regular expression.
        let m = search_text(&q("(a+b)*"), text, 10);
        assert_eq!(m.len(), 1);
        assert_eq!(text.get(m[0].range.clone()), Some("(a+b)*"));
        assert!(search_text(&q("a.b"), "axb\n", 10).is_empty());
        // Unicode case folding.
        let m = search_text(&q("ÉTÉ"), "un été chaud\n", 10);
        assert_eq!(m[0].matched, "été");
    }

    #[test]
    fn every_match_on_a_line_is_marked_and_the_first_is_the_target() {
        let text = "intro\nab ab ab\n";
        let m = search_text(&q("ab"), text, 10);
        assert_eq!(m.len(), 1, "one row per line");
        assert_eq!(m[0].range, 6..8);
        assert_eq!(marks(&m[0]), ["ab", "ab", "ab"]);
        assert_eq!(m[0].preview, "ab ab ab");
    }

    #[test]
    fn crlf_lines_number_and_preview_like_lf() {
        let text = "one\r\ntwo match\r\nthree\r\nmatch\r\n";
        let m = search_text(&q("match"), text, 10);
        assert_eq!(m.iter().map(|m| m.line).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(m[0].preview, "two match");
        assert_eq!(m[1].preview, "match");
        for m in &m {
            assert_eq!(text.get(m.range.clone()), Some("match"));
        }
    }

    #[test]
    fn previews_cut_on_char_boundaries() {
        // Long lines of CJK and emoji (multi-byte, ZWJ) around the match.
        let family = "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}";
        let before = "漢字".repeat(40);
        let after = family.repeat(60);
        let line = format!("{before}MATCH{after}");
        let text = format!("x\n{line}\n");
        let m = search_text(&q("match"), &text, 10);
        let m = &m[0];
        assert_eq!(text.get(m.range.clone()), Some("MATCH"));
        assert!(m.preview.starts_with('…') && m.preview.ends_with('…'));
        assert_eq!(marks(m), ["MATCH"]);
        let shown = m.preview.trim_start_matches('…').trim_end_matches('…');
        assert!(line.contains(shown));
        assert_eq!(
            shown.chars().count(),
            PREVIEW_CHARS,
            "PREVIEW_CHARS from the cut"
        );
        assert_eq!(
            shown
                .find("MATCH")
                .map(|i| shown.get(..i).unwrap().chars().count()),
            Some(PREVIEW_BEFORE)
        );
        // A short line is shown whole, without its indentation.
        let m = search_text(&q("é"), "\t  café 🎉\n", 10);
        assert_eq!(m[0].preview, "café 🎉");
        assert_eq!(marks(&m[0]), ["é"]);
    }

    /// The preview as first written: every match on the line found, every
    /// char before the match walked. `preview` must agree with it.
    fn full_preview(line: &str, found: &[Range<usize>]) -> (String, Vec<Range<usize>>) {
        let first = found.first().map_or(0, |r| r.start);
        let indent = line.len() - line.trim_start().len();
        let mut from = indent.min(first);
        let before: Vec<usize> = line
            .get(from..first)
            .unwrap()
            .char_indices()
            .map(|(i, _)| from + i)
            .collect();
        let cut_before = before.len() > PREVIEW_BEFORE;
        if cut_before {
            from = before[before.len() - PREVIEW_BEFORE];
        }
        let to = line
            .get(from..)
            .unwrap()
            .char_indices()
            .nth(PREVIEW_CHARS)
            .map_or(line.len(), |(i, _)| from + i);
        let mut out = String::new();
        if cut_before {
            out.push('…');
        }
        let shift = out.len();
        out.extend(line.get(from..to).unwrap().chars().map(|c| {
            if c.is_ascii_control() {
                ' '
            } else {
                c
            }
        }));
        if to < line.len() {
            out.push('…');
        }
        let marked = found
            .iter()
            .filter(|r| r.start >= from && r.end <= to && r.start < r.end)
            .map(|r| r.start - from + shift..r.end - from + shift)
            .collect();
        (out, marked)
    }

    /// The fast preview (only its window searched and walked) agrees with
    /// the full one, for matches at every distance from the cuts, after
    /// indentation and multi-byte text, with repeats that straddle a cut.
    #[test]
    fn the_preview_agrees_with_the_full_computation() {
        let query = q("Ab");
        let fills = ["x", "é", "漢", "🎉", "a", " "];
        let mut checked = 0;
        for indent in ["", "  ", "\t "] {
            for fill in fills {
                for before in [0, 1, 23, 24, 25, 26, 40, 130] {
                    for after in [0, 1, 70, 74, 75, 76, 77, 98, 99, 100, 300] {
                        for gap in [0, 3, 50] {
                            let line = format!(
                                "{indent}{}ab{}aB{}",
                                fill.repeat(before),
                                fill.repeat(gap),
                                fill.repeat(after)
                            );
                            let mut found = vec![];
                            let _ = query.matcher.find_iter(line.as_bytes(), |r| {
                                found.push(r.start()..r.end());
                                true
                            });
                            let fast = preview(&query.matcher, &line, found[0].clone());
                            assert_eq!(fast, full_preview(&line, &found), "{line:?}");
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert!(checked > 1000);
    }

    #[test]
    fn a_match_cut_off_by_the_preview_is_not_marked() {
        let line = format!("{}needle", "a".repeat(30));
        let far = format!("needle{}needle", "b".repeat(200));
        let m = search_text(&q("needle"), &format!("{line}\n{far}\n"), 10);
        assert_eq!(marks(&m[0]), ["needle"]);
        assert!(m[0].preview.starts_with('…'));
        assert_eq!(marks(&m[1]), ["needle"], "the second is out of view");
    }

    #[test]
    fn tabs_show_as_spaces() {
        let m = search_text(&q("b"), "a\tb\n", 10);
        assert_eq!(m[0].preview, "a b");
        assert_eq!(marks(&m[0]), ["b"]);
    }

    #[test]
    fn searches_markdown_files_in_order_and_honours_ignore_files() {
        let d = tree(&[
            ("b.md", "find me\n"),
            ("a/c.md", "and FIND me\nfind again\n"),
            ("notes.txt", "find\n"),
            ("node_modules/x.md", "find\n"),
            (".hidden.md", "find\n"),
            (".git/info.md", "find\n"),
        ]);
        fs::write(d.path().join(".gitignore"), "node_modules/\n").unwrap();
        let (hits, s) = go(d.path(), "find", MAX_RESULTS);
        let rels: Vec<&str> = hits.iter().map(|h| h.rel.as_str()).collect();
        assert_eq!(rels, [".hidden.md", "a/c.md", "b.md"]);
        assert_eq!(hits[1].lines.len(), 2);
        assert_eq!(hits[1].path, d.path().join("a/c.md"));
        assert_eq!(
            s,
            Summary {
                files: 3,
                lines: 4,
                truncated: false,
                skipped: 0
            }
        );
    }

    #[test]
    fn stops_at_the_limit_and_says_so() {
        let d = tree(&[("a.md", "x\nx\nx\n"), ("b.md", "x\n"), ("c.md", "x\n")]);
        let (hits, s) = go(d.path(), "x", 4);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[1].lines.len(), 1);
        assert!(s.truncated);
        assert_eq!(s.lines, 4);
        // Exactly the limit is not "more".
        let (_, s) = go(d.path(), "x", 5);
        assert!(!s.truncated);
    }

    #[test]
    fn skips_large_binary_and_non_utf8_files() {
        let d = tree(&[("ok.md", "word\n")]);
        fs::write(d.path().join("bin.md"), b"word\0\n").unwrap();
        fs::write(d.path().join("latin1.md"), b"caf\xe9 word\n").unwrap();
        let big = "word\n".repeat((MAX_FILE_BYTES as usize) / 5 + 1);
        fs::write(d.path().join("big.md"), big).unwrap();
        let (hits, s) = go(d.path(), "word", MAX_RESULTS);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rel, "ok.md");
        assert_eq!(s.skipped, 3);
    }

    #[test]
    fn offsets_are_after_the_bom() {
        let d = tree(&[]);
        fs::write(d.path().join("a.md"), "\u{FEFF}héllo world\n").unwrap();
        let (hits, _) = go(d.path(), "world", MAX_RESULTS);
        assert_eq!(hits[0].lines[0].range, 7..12, "as the buffer holds it");
    }

    #[test]
    fn open_documents_are_searched_as_they_are_edited() {
        let d = tree(&[("a.md", "old text\n"), ("b.md", "old text\n")]);
        // Keys are canonical, as the app gives them: macOS temp dirs sit
        // under /var, a link to /private/var.
        let a = fs::canonicalize(d.path().join("a.md")).unwrap();
        let open = HashMap::from([(a, Arc::from("new\nold and new\n"))]);
        let mut hits = vec![];
        let s = search_folder(
            d.path(),
            &q("new"),
            |k| open.get(k).cloned(),
            MAX_RESULTS,
            &AtomicBool::new(false),
            |h| hits.push(h),
        )
        .unwrap();
        assert_eq!(s.lines, 2);
        assert_eq!(hits[0].rel, "a.md");
        assert_eq!(hits[0].lines[1].range, 12..15);
    }

    #[test]
    fn a_cancelled_search_gives_nothing() {
        let d = tree(&[("a.md", "x\n")]);
        let cancel = AtomicBool::new(true);
        let mut called = false;
        let r = search_folder(d.path(), &q("x"), |_| None, 10, &cancel, |_| called = true);
        assert_eq!(r, None);
        assert!(!called);
    }

    /// Cancelling from the callback (as a closed overlay does, between
    /// files) stops the walk before the next file.
    #[test]
    fn cancelling_midway_stops_before_the_next_file() {
        let d = tree(&[("a.md", "x\n"), ("b.md", "x\n"), ("c.md", "x\n")]);
        let cancel = AtomicBool::new(false);
        let mut seen = 0;
        let r = search_folder(
            d.path(),
            &q("x"),
            |_| None,
            10,
            &cancel,
            |_| {
                seen += 1;
                cancel.store(true, Ordering::Relaxed);
            },
        );
        assert_eq!(r, None);
        assert_eq!(seen, 1);
    }

    /// A Folder reached through a link (as `/var` is on macOS) still finds
    /// its open Documents, which are keyed by canonical path.
    #[cfg(unix)]
    #[test]
    fn open_documents_are_found_under_a_linked_root() {
        let d = tree(&[("real/a.md", "disk\n")]);
        std::os::unix::fs::symlink(d.path().join("real"), d.path().join("alias")).unwrap();
        let a = fs::canonicalize(d.path().join("real/a.md")).unwrap();
        let open = HashMap::from([(a, Arc::from("buffer\n"))]);
        let mut hits = vec![];
        search_folder(
            &d.path().join("alias"),
            &q("buffer"),
            |k| open.get(k).cloned(),
            10,
            &AtomicBool::new(false),
            |h| hits.push(h),
        )
        .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rel, "a.md");
        assert_eq!(hits[0].path, d.path().join("alias/a.md"));
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_open_document_is_searched_as_open() {
        let d = tree(&[("real.md", "disk\n")]);
        std::os::unix::fs::symlink(d.path().join("real.md"), d.path().join("link.md")).unwrap();
        let real = fs::canonicalize(d.path().join("real.md")).unwrap();
        let open = HashMap::from([(real, Arc::from("buffer\n"))]);
        let mut hits = vec![];
        search_folder(
            &fs::canonicalize(d.path()).unwrap(),
            &q("buffer"),
            |k| open.get(k).cloned(),
            10,
            &AtomicBool::new(false),
            |h| hits.push(h),
        )
        .unwrap();
        let rels: Vec<&str> = hits.iter().map(|h| h.rel.as_str()).collect();
        assert_eq!(rels, ["link.md", "real.md"]);
    }
}
