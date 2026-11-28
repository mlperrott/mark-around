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
    let query = normalize(query);
    if query.trim().is_empty() {
        let mut order: Vec<usize> = (0..candidates.len()).collect();
        order.sort_by_key(|&i| {
            let c = &candidates[i];
            (!c.enabled, std::cmp::Reverse(c.boost), i)
        });
        order.truncate(limit);
        return order
            .into_iter()
            .map(|index| Hit {
                index,
                score: candidates[index].boost,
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
            let name = c
                .name_start
                .and_then(|start| {
                    let name = Utf32Str::new(&c.text, &mut buf).slice(start..);
                    pattern.score(name, &mut matcher)
                })
                .map_or(0, |s| s + NAME_BONUS);
            Some((i, full.max(name) + c.boost))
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
            let in_name = c.name_start.filter(|&start| {
                let name = Utf32Str::new(&c.text, &mut buf).slice(start..);
                let s = pattern.indices(name, &mut matcher, &mut positions);
                s.is_some_and(|s| s + NAME_BONUS + c.boost == score)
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
