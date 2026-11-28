//! Fuzzy ranking of file paths and command names (nucleo, PRD 5).
//!
//! A query is split on whitespace into words, and every word must match
//! (fuzzily, in order) somewhere in a candidate. nucleo scores each match:
//! consecutive characters and characters at the start of a word (after
//! `/`, a space, `-`, `_`, `.` or a lower-to-upper case change) score more.
//! Case is ignored unless the query has an upper-case letter, and Latin
//! accents are folded (`e` matches `é`).
//!
//! On top of nucleo's score, for paths:
//! * a match that lies wholly inside the file name beats one spread across
//!   directories (`NAME_BONUS`), so `read` finds `docs/README.md` before
//!   `release/adr/index.md`;
//! * the caller's `boost` (recently used or open files) is added;
//! * candidates that cannot be chosen (`enabled: false`, such as files
//!   that do not open) rank after every one that can.
//!
//! Ties go to the shorter text, then to the text in order, so a ranking is
//! deterministic. `\` is matched as `/`, so a query typed with Windows
//! separators finds the same files on every platform.

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

/// Added to a match that lies wholly in the file name: worth about two
/// matched characters at word starts.
pub const NAME_BONUS: u32 = 48;

/// Something to rank: a path relative to its Folder, or a command name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// What is matched, with `\` already turned into `/`.
    text: String,
    /// The char index at which the file name starts; `None` for a command.
    name_start: Option<usize>,
    /// Added to the score of a match (recently used or open files).
    pub boost: u32,
    /// Whether it can be chosen; one that cannot ranks after those that can.
    pub enabled: bool,
}

impl Candidate {
    /// A file, by its path relative to the Folder (`/` or `\` separated).
    pub fn path(rel: &str) -> Self {
        let text = normalize(rel);
        let name_start = text
            .chars()
            .enumerate()
            .filter(|(_, c)| *c == '/')
            .last()
            .map_or(0, |(i, _)| i + 1);
        Self {
            text,
            name_start: Some(name_start),
            boost: 0,
            enabled: true,
        }
    }

    /// A command name, or any text without a file-name part.
    pub fn text(text: &str) -> Self {
        Self {
            text: text.to_string(),
            name_start: None,
            boost: 0,
            enabled: true,
        }
    }

    pub fn boosted(mut self, boost: u32) -> Self {
        self.boost = boost;
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// The matched text: the input with `\` as `/`. It has the same chars
    /// as the input, so `Hit::positions` index either.
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

/// A candidate that matched the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Its index in the candidates given to `rank`.
    pub index: usize,
    pub score: u32,
    /// The matched chars (char indices into the candidate's text), in
    /// order, for highlighting.
    pub positions: Vec<usize>,
}

fn normalize(s: &str) -> String {
    s.replace('\\', "/")
}

/// The best `limit` candidates for `query`, best first. An empty query
/// matches everything: enabled first, then by boost, then in the order
/// given.
pub fn rank(query: &str, candidates: &[Candidate], limit: usize) -> Vec<Hit> {
    rank_boosted(query, candidates, &HashMap::new(), limit)
}

/// `rank`, with `boosts[i]` added to candidate `i`'s own boost: a caller
/// that keeps one list of candidates for many searches (a Folder's files)
/// boosts the few open or recent ones without copying the list.
pub fn rank_boosted(
    query: &str,
    candidates: &[Candidate],
    boosts: &HashMap<usize, u32>,
    limit: usize,
) -> Vec<Hit> {
    let boost = |i: usize| candidates[i].boost + boosts.get(&i).copied().unwrap_or(0);
    let query = normalize(query);
    if query.trim().is_empty() {
        return top_in_order(candidates, boosts, limit)
            .into_iter()
            .map(|index| Hit {
                index,
                score: boost(index),
                positions: vec![],
            })
            .collect();
    }
    let pattern = Pattern::new(
        &query,
        CaseMatching::Smart,
        Normalization::Smart,
        AtomKind::Fuzzy,
    );
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let mut buf = Vec::new();
    // Score everything without positions (the cheap pass); positions only
    // for the hits kept.
    let mut scored: Vec<(usize, u32)> = candidates
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let full = pattern.score(Utf32Str::new(&c.text, &mut buf), &mut matcher)?;
            let name = name_part(c, &mut buf)
                .and_then(|name| pattern.score(name, &mut matcher))
                .map_or(0, |s| s + NAME_BONUS);
            Some((i, full.max(name) + boost(i)))
        })
        .collect();
    scored.sort_by(|&(a, sa), &(b, sb)| {
        let (ca, cb) = (&candidates[a], &candidates[b]);
        cb.enabled
            .cmp(&ca.enabled)
            .then(sb.cmp(&sa))
            .then(ca.text.len().cmp(&cb.text.len()))
            .then(ca.text.cmp(&cb.text))
            .then(a.cmp(&b))
    });
    scored.truncate(limit);
    scored
        .into_iter()
        .map(|(index, score)| {
            let c = &candidates[index];
            let mut positions: Vec<u32> = vec![];
            let in_name = c.name_start.filter(|_| {
                name_part(c, &mut buf).is_some_and(|name| {
                    let s = pattern.indices(name, &mut matcher, &mut positions);
                    s.is_some_and(|s| s + NAME_BONUS + boost(index) == score)
                })
            });
            if let Some(start) = in_name {
                for p in &mut positions {
                    *p += start as u32;
                }
            } else {
                positions.clear();
                let _ = pattern.indices(
                    Utf32Str::new(&c.text, &mut buf),
                    &mut matcher,
                    &mut positions,
                );
            }
            // Each word reports its own positions; they may overlap.
            positions.sort_unstable();
            positions.dedup();
            Hit {
                index,
                score,
                positions: positions.into_iter().map(|p| p as usize).collect(),
            }
        })
        .collect()
}

/// The file-name part of a path candidate, as nucleo sees it. nucleo counts
/// chars here because its grapheme segmentation is off (Cargo.toml), so
/// `name_start`, a char index, indexes it; it is bounds-checked all the same.
fn name_part<'a>(c: &'a Candidate, buf: &'a mut Vec<char>) -> Option<Utf32Str<'a>> {
    let start = c.name_start?;
    let all = Utf32Str::new(&c.text, buf);
    (start <= all.len()).then(|| all.slice(start..))
}

/// The empty query's ranking: the first `limit` by (enabled, boost, order),
/// in one pass with a bounded heap, so a Folder of 200,000 files is not
/// sorted on every open.
fn top_in_order(
    candidates: &[Candidate],
    boosts: &HashMap<usize, u32>,
    limit: usize,
) -> Vec<usize> {
    if limit == 0 {
        return vec![];
    }
    // The boosted few, in order, met as the scan reaches them: no lookup
    // per candidate.
    let mut boosted: Vec<(usize, u32)> = boosts.iter().map(|(&i, &b)| (i, b)).collect();
    boosted.sort_unstable();
    let mut boosted = boosted.into_iter().peekable();
    // Larger is worse: (cannot be chosen, -boost, index).
    let mut heap: BinaryHeap<(bool, Reverse<u32>, usize)> = BinaryHeap::with_capacity(limit + 1);
    for (i, c) in candidates.iter().enumerate() {
        let extra = boosted.next_if(|&(b, _)| b == i).map_or(0, |(_, b)| b);
        let boost = c.boost + extra;
        if heap.len() == limit && boost == 0 {
            // Unboosted and later than every one kept: better than the
            // worst only if that one cannot be chosen and this one can.
            if let Some(&(worst_off, _, _)) = heap.peek() {
                if !(worst_off && c.enabled) {
                    continue;
                }
            }
        }
        let k = (!c.enabled, Reverse(boost), i);
        if heap.len() < limit {
            heap.push(k);
        } else if heap.peek().is_some_and(|w| k < *w) {
            heap.pop();
            heap.push(k);
        }
    }
    let mut top = heap.into_vec();
    top.sort_unstable();
    top.into_iter().map(|(_, _, i)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(ps: &[&str]) -> Vec<Candidate> {
        ps.iter().map(|p| Candidate::path(p)).collect()
    }

    fn ranked<'a>(query: &str, ps: &[&'a str]) -> Vec<&'a str> {
        rank(query, &paths(ps), 100)
            .into_iter()
            .map(|h| ps[h.index])
            .collect()
    }

    fn chars_at(text: &str, positions: &[usize]) -> String {
        let chars: Vec<char> = text.chars().collect();
        positions.iter().map(|&i| chars[i]).collect()
    }

    #[test]
    fn consecutive_matches_beat_scattered_ones() {
        assert_eq!(
            ranked("note", &["n-o-t-e.md", "notes.md"]),
            ["notes.md", "n-o-t-e.md"]
        );
    }

    #[test]
    fn word_starts_beat_the_middle_of_words() {
        // "gs" at the starts of "getting" and "started", not inside "logs".
        assert_eq!(
            ranked("gs", &["blogs.md", "getting-started.md"]),
            ["getting-started.md", "blogs.md"]
        );
        // Camel case counts as a word start.
        assert_eq!(
            ranked("rn", &["return.md", "ReleaseNotes.md"]),
            ["ReleaseNotes.md", "return.md"]
        );
    }

    #[test]
    fn a_match_in_the_file_name_beats_one_across_directories() {
        assert_eq!(
            ranked("read", &["release/adr/index.md", "docs/README.md"]),
            ["docs/README.md", "release/adr/index.md"]
        );
        let c = paths(&["docs/README.md"]);
        let h = &rank("read", &c, 10)[0];
        assert_eq!(chars_at(c[0].as_str(), &h.positions), "READ");
        assert_eq!(h.positions, [5, 6, 7, 8], "in the name, not in docs/");
    }

    #[test]
    fn directories_can_be_matched_too() {
        assert_eq!(
            ranked("adr 0002", &["docs/adr/0002-lossless.md", "docs/0002.md"]),
            ["docs/adr/0002-lossless.md"],
            "every word must match"
        );
        assert_eq!(
            ranked("docs/gui", &["docs/guide.md", "guide.md"]),
            ["docs/guide.md"]
        );
    }

    #[test]
    fn case_is_ignored_unless_the_query_has_capitals() {
        assert_eq!(ranked("readme", &["README.md"]), ["README.md"]);
        assert_eq!(ranked("README", &["readme.md", "README.md"]), ["README.md"]);
    }

    #[test]
    fn windows_separators_match_as_slashes() {
        let ps = ["docs\\guide\\intro.md", "docs/guide/other.md", "intro.md"];
        assert_eq!(ranked("docs\\guide\\in", &ps), ["docs\\guide\\intro.md"]);
        assert_eq!(ranked("guide/intro", &ps), ["docs\\guide\\intro.md"]);
        // The file name starts after the last separator of either kind.
        let c = Candidate::path("docs\\guide\\intro.md");
        assert_eq!(c.as_str(), "docs/guide/intro.md");
        let h = &rank("intro", std::slice::from_ref(&c), 1)[0];
        assert_eq!(h.positions, [11, 12, 13, 14, 15]);
    }

    #[test]
    fn unicode_names_match_by_char_and_fold_accents() {
        let ps = ["notes/café.md", "日本語/メモ.md", "Ünïcödé.md"];
        assert_eq!(ranked("cafe", &ps), ["notes/café.md"]);
        assert_eq!(ranked("メモ", &ps), ["日本語/メモ.md"]);
        assert_eq!(ranked("unicode", &ps), ["Ünïcödé.md"]);
        // Positions are char indices, not bytes.
        let c = Candidate::path("日本語/メモ.md");
        let h = &rank("メモ", std::slice::from_ref(&c), 1)[0];
        assert_eq!(chars_at(c.as_str(), &h.positions), "メモ");
        assert_eq!(h.positions, [4, 5]);
    }

    /// Positions are chars, not grapheme clusters or bytes, so they index
    /// the text as `Entry` highlighting counts it, even where a grapheme is
    /// several chars (ZWJ emoji, combining marks, NFD names from macOS).
    #[test]
    fn positions_are_chars_in_multi_char_graphemes() {
        for (path, query, want) in [
            ("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}/a.md", "a", "a"),
            ("e\u{301}\u{302}/a.md", "a", "a"),
            ("cafe\u{301}/readme.md", "read", "read"),
            ("cafe\u{301}/readme.md", "cafe", "cafe"),
            ("notes/cafe\u{301}.md", "cafe", "cafe"),
        ] {
            let c = Candidate::path(path);
            let hits = rank(query, std::slice::from_ref(&c), 1);
            assert_eq!(hits.len(), 1, "{path:?} matches {query:?}");
            assert_eq!(chars_at(c.as_str(), &hits[0].positions), want, "{path:?}");
        }
        // In the name: positions after the directory's every char.
        let c = Candidate::path("cafe\u{301}/readme.md");
        assert_eq!(
            rank("read", std::slice::from_ref(&c), 1)[0].positions,
            [6, 7, 8, 9]
        );
        let c = Candidate::path("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}/a.md");
        assert_eq!(rank("a", std::slice::from_ref(&c), 1)[0].positions, [6]);
    }

    #[test]
    fn boost_and_enabled_reorder_close_matches() {
        let mut c = paths(&["a/notes.md", "b/notes.md"]);
        assert_eq!(rank("notes", &c, 10)[0].index, 0, "same score: in order");
        c[1].boost = 10;
        assert_eq!(rank("notes", &c, 10)[0].index, 1, "boosted");
        // A file that cannot open ranks after every one that can, even a
        // worse match.
        let c = vec![
            Candidate::path("logo.png").enabled(false),
            Candidate::path("l-o-g-o.md"),
        ];
        let order: Vec<usize> = rank("logo", &c, 10).iter().map(|h| h.index).collect();
        assert_eq!(order, [1, 0]);
    }

    #[test]
    fn an_empty_query_lists_everything_enabled_and_boosted_first() {
        let c = vec![
            Candidate::path("a.png").enabled(false),
            Candidate::path("b.md"),
            Candidate::path("c.md").boosted(5),
            Candidate::path("d.md"),
        ];
        let order: Vec<usize> = rank("  ", &c, 3).iter().map(|h| h.index).collect();
        assert_eq!(order, [2, 1, 3], "and capped at the limit");
    }

    /// The one-pass empty-query ranking agrees with a full sort.
    #[test]
    fn the_empty_query_ranking_matches_a_full_sort() {
        let mut seed = 0x2545_f491_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for round in 0..200 {
            let n = (next() % 300) as usize;
            let c: Vec<Candidate> = (0..n)
                .map(|i| {
                    let r = next();
                    Candidate::path(&format!("{i}.md"))
                        .enabled(r % 5 != 0)
                        .boosted(if r % 7 == 0 { (r % 3) as u32 } else { 0 })
                })
                .collect();
            let boosts: HashMap<usize, u32> = if round % 2 == 0 {
                HashMap::new()
            } else {
                (0..n)
                    .filter(|_| next() % 10 == 0)
                    .map(|i| (i, 5))
                    .collect()
            };
            let limit = (next() % 120) as usize;
            let mut want: Vec<usize> = (0..n).collect();
            want.sort_by_key(|&i| {
                let b = c[i].boost + boosts.get(&i).copied().unwrap_or(0);
                (!c[i].enabled, std::cmp::Reverse(b), i)
            });
            want.truncate(limit);
            let got: Vec<usize> = rank_boosted("", &c, &boosts, limit)
                .iter()
                .map(|h| h.index)
                .collect();
            assert_eq!(got, want, "round {round}");
        }
    }

    #[test]
    fn caller_boosts_add_to_a_candidates_own() {
        let c = paths(&["a/notes.md", "b/notes.md", "c/notes.md"]);
        let boosts = HashMap::from([(2, 10)]);
        let order = |q: &str| -> Vec<usize> {
            rank_boosted(q, &c, &boosts, 10)
                .iter()
                .map(|h| h.index)
                .collect()
        };
        assert_eq!(order("notes"), [2, 0, 1]);
        assert_eq!(order(""), [2, 0, 1]);
    }

    #[test]
    fn ties_go_to_the_shorter_path() {
        assert_eq!(
            ranked("guide", &["x/y/guide.md", "guide.md"]),
            ["guide.md", "x/y/guide.md"]
        );
    }

    #[test]
    fn command_names_rank_by_word_starts() {
        let c: Vec<Candidate> = ["Insert Row Above", "Italic", "Insert Column Right"]
            .iter()
            .map(|t| Candidate::text(t))
            .collect();
        let order: Vec<usize> = rank("ira", &c, 10).iter().map(|h| h.index).collect();
        assert_eq!(order[0], 0);
        assert_eq!(rank("it", &c, 10)[0].index, 1);
        assert!(rank("zzz", &c, 10).is_empty());
    }
}
