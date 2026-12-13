//! The Outline: a Document's headings, read from the block index
//! (ADR-0003), never by parsing the whole Document again.
//!
//! The Outline lists the top-level ATX and setext heading blocks of a
//! [`BlockIndex`]. A heading inside a blockquote, list or alert is not a
//! top-level block, so it is not listed. Each heading's title is its text
//! as rendered: inline markup stripped, links and images as their text,
//! escapes and entities resolved.
//!
//! [`Outline::update`] keeps an Outline current after edits without
//! reading every heading's text again. [`Changes`] records the edits made
//! since the last update as one replaced byte range. A heading whose bytes
//! lie wholly outside that range, and that the block index still has at
//! the same (shifted) range, has the same text, so it keeps its title; only
//! the headings the edits touched are read. Anything else (an undo, a
//! reload) is [`Changes::All`], and every heading is read again.

use crate::{dialect_options, BlockIndex, BlockKind};
use pulldown_cmark::{BrokenLink, CowStr, Event, LinkType, Parser, Tag, TagEnd};
use std::collections::HashMap;
use std::collections::VecDeque;
use std::ops::Range;

/// One heading of the Outline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    /// 1 to 6.
    pub level: u8,
    /// The heading block's byte range, as the block index has it.
    pub range: Range<usize>,
    /// The heading's text as rendered (see [`heading_title`]).
    pub title: String,
    /// Depth in the Outline's tree: 0 at the top, one more than the
    /// nearest heading before it of a lower level. A Document that starts
    /// at `##`, or skips from `#` to `###`, does not leave empty levels.
    pub depth: usize,
    /// Identity across updates, for state kept per heading (a collapsed
    /// section, the keyboard's row). Kept while the heading's first byte
    /// survives the edits (typing in its text keeps it), and by a heading
    /// the edits touched when they did not (its level changed, its marker
    /// typed over); after [`Changes::All`] it is matched by level and
    /// title, and then by its first byte's offset whatever its level.
    pub id: u64,
}

/// The edits made since an Outline was last brought up to date.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Changes {
    /// The text is as it was.
    #[default]
    None,
    /// The old bytes `start..old_end` are now `start..new_end`; the bytes
    /// before are unchanged, and those after are unchanged but shifted.
    Edit {
        start: usize,
        old_end: usize,
        new_end: usize,
    },
    /// Anything may have changed.
    All,
}

impl Changes {
    /// Record that `old_len` bytes at `start` (in the current text) were
    /// replaced by `new_len` bytes.
    pub fn edit(&mut self, start: usize, old_len: usize, new_len: usize) {
        let (Some(end), Some(new_end)) = (start.checked_add(old_len), start.checked_add(new_len))
        else {
            *self = Changes::All;
            return;
        };
        *self = match *self {
            Changes::None => Changes::Edit {
                start,
                old_end: end,
                new_end,
            },
            Changes::Edit {
                start: a,
                old_end: b,
                new_end: b2,
            } => {
                // The union of the two edits, in the current text: it ends
                // at or after `b2`, the end of the earlier edit's bytes, so
                // everything after it is the original text, shifted. Ends
                // past what a text can hold say anything may have changed.
                let lo = a.min(start);
                let hi = b2.max(end);
                match (
                    (hi - b2).checked_add(b),
                    (hi - old_len).checked_add(new_len),
                ) {
                    (Some(old_end), Some(new_end)) => Changes::Edit {
                        start: lo,
                        old_end,
                        new_end,
                    },
                    _ => Changes::All,
                }
            }
            Changes::All => Changes::All,
        };
    }
}

/// What an [`Outline::update`] changed of what a reader of the Outline
/// sees: the headings' ids, levels and titles (and so their depths).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Changed {
    /// Nothing: only the headings' ranges may have moved. A caller drawing
    /// the Outline need not redraw it after typing in a paragraph.
    Nothing,
    /// Only the titles of some headings in this range of indices; the
    /// headings, ids and levels are as they were. Typing in a heading
    /// changes its title alone.
    Titles(Range<usize>),
    /// Anything may have changed.
    Headings,
}

impl Changed {
    /// Anything a reader sees changed.
    pub fn any(&self) -> bool {
        *self != Changed::Nothing
    }
}

/// The headings of a Document, in order.
#[derive(Debug, Clone, Default)]
pub struct Outline {
    headings: Vec<Heading>,
    next_id: u64,
}

impl Outline {
    /// Read every heading of `index`. `slice` reads the indexed text by
    /// byte range (`None` if the range is not valid).
    pub fn build(index: &BlockIndex, slice: impl Fn(Range<usize>) -> Option<String>) -> Self {
        let mut o = Self::default();
        o.rebuild(index, &slice);
        o
    }

    pub fn headings(&self) -> &[Heading] {
        &self.headings
    }

    /// Bring the Outline up to date with `index` after `changes`; `text_len`
    /// is the indexed text's length. Only headings the changes touched are
    /// read through `slice`.
    pub fn update(
        &mut self,
        index: &BlockIndex,
        slice: impl Fn(Range<usize>) -> Option<String>,
        changes: &Changes,
        text_len: usize,
    ) -> Changed {
        match *changes {
            Changes::None => Changed::Nothing,
            Changes::All => {
                self.rebuild(index, &slice);
                Changed::Headings
            }
            Changes::Edit {
                start,
                old_end,
                new_end,
            } => {
                // Offsets come from the caller: anything inconsistent is
                // read again in full, as is an edit that would shift a
                // heading past what a text can hold.
                let last = self.headings.last().map_or(0, |h| h.range.end);
                let fits = last.saturating_sub(old_end).checked_add(new_end).is_some();
                if start > old_end.min(new_end) || new_end > text_len || !fits {
                    self.rebuild(index, &slice);
                    Changed::Headings
                } else {
                    self.patch(index, &slice, start, old_end, new_end)
                }
            }
        }
    }

    /// The fast path: old headings outside `start..old_end` keep their
    /// titles where the index still has them, shifted; the rest are read.
    fn patch(
        &mut self,
        index: &BlockIndex,
        slice: &impl Fn(Range<usize>) -> Option<String>,
        start: usize,
        old_end: usize,
        new_end: usize,
    ) -> Changed {
        // Only for offsets at or after `old_end`, and no later than the
        // last heading's end: `update` checked that it fits.
        let shift = |o: usize| o - old_end + new_end;
        // Each old heading's first byte in the new text, if it survived,
        // and its whole range there if none of its bytes was edited. The
        // surviving starts increase: those before the edit stay below
        // `start`, those after it move to `new_end` or later.
        let mut old = std::mem::take(&mut self.headings);
        let mapped: Vec<(Option<usize>, Option<Range<usize>>)> = old
            .iter()
            .map(|h| {
                let (s, e) = (h.range.start, h.range.end);
                if e <= start {
                    (Some(s), Some(s..e))
                } else if s >= old_end {
                    (Some(shift(s)), Some(shift(s)..shift(e)))
                } else if s < start {
                    (Some(s), None)
                } else {
                    (None, None)
                }
            })
            .collect();
        let mut j = 0;
        let mut fresh = Vec::with_capacity(old.len());
        // For each new heading: whether its level and title are those of
        // the old heading whose id it took.
        let mut kept = Vec::with_capacity(old.len());
        let mut used = vec![false; old.len()];
        // New headings with no old one at their start, by index in `fresh`.
        let mut unmatched = Vec::new();
        for b in index.blocks() {
            let BlockKind::Heading(level) = b.kind else {
                continue;
            };
            while j < old.len() && mapped[j].0.is_none_or(|s| s < b.range.start) {
                j += 1;
            }
            let Some(h) = old
                .get_mut(j)
                .filter(|_| mapped[j].0 == Some(b.range.start))
            else {
                unmatched.push(fresh.len());
                kept.push(false);
                fresh.push(Heading {
                    level,
                    range: b.range.clone(),
                    title: read_title(slice, b.range.clone()),
                    depth: 0,
                    id: 0,
                });
                continue;
            };
            used[j] = true;
            let (title, same) = if mapped[j].1.as_ref() == Some(&b.range) {
                // Its bytes are as they were: so is its title. Each old
                // heading is matched once, so it can be moved.
                (std::mem::take(&mut h.title), true)
            } else {
                let t = read_title(slice, b.range.clone());
                let same = t == h.title;
                (t, same)
            };
            kept.push(same && level == h.level);
            fresh.push(Heading {
                level,
                range: b.range.clone(),
                title,
                depth: 0,
                id: h.id,
            });
        }
        // A heading edited at its first byte (its level changed, its
        // marker typed over) has no old heading at its start. The old
        // headings the edits touched that kept no id pass theirs, in order,
        // to the new headings the edits touched, so a collapsed section
        // stays collapsed.
        let mut touched_old = old
            .iter()
            .enumerate()
            .filter(|(k, h)| !used[*k] && h.range.start <= old_end && h.range.end >= start);
        for i in unmatched {
            let r = &fresh[i].range;
            let touched = r.start <= new_end && r.end >= start;
            fresh[i].id = match touched.then(|| touched_old.next()).flatten() {
                Some((_, h)) => {
                    kept[i] = fresh[i].level == h.level && fresh[i].title == h.title;
                    h.id
                }
                None => self.new_id(),
            };
        }
        // The same headings if each kept the id and level of the old one at
        // its place; then only the titles of those not `kept` changed.
        let same = fresh.len() == old.len()
            && fresh
                .iter()
                .zip(&old)
                .all(|(n, o)| n.id == o.id && n.level == o.level);
        let changed = if !same {
            Changed::Headings
        } else {
            match kept.iter().position(|k| !k) {
                None => Changed::Nothing,
                Some(lo) => {
                    let hi = kept.iter().rposition(|k| !k).unwrap_or(lo) + 1;
                    Changed::Titles(lo..hi)
                }
            }
        };
        self.headings = fresh;
        self.set_depths();
        changed
    }

    /// Read every heading again. Ids pass to the new headings of the same
    /// level and title, in order, and then to those that start at the same
    /// offset, whatever their level and title (a heading whose text or
    /// level an undo changed, as [`Self::patch`] keeps a heading's id while
    /// its first byte survives), so a collapsed section stays collapsed
    /// through an undo or a reload.
    fn rebuild(&mut self, index: &BlockIndex, slice: &impl Fn(Range<usize>) -> Option<String>) {
        let old = std::mem::take(&mut self.headings);
        let mut by_title: HashMap<(u8, String), VecDeque<usize>> = HashMap::new();
        for (k, h) in old.iter().enumerate() {
            by_title
                .entry((h.level, h.title.clone()))
                .or_default()
                .push_back(k);
        }
        let mut used = vec![false; old.len()];
        let mut fresh = Vec::new();
        let mut unmatched = Vec::new();
        for b in index.blocks() {
            let BlockKind::Heading(level) = b.kind else {
                continue;
            };
            let title = read_title(slice, b.range.clone());
            let key = (level, title);
            let k = by_title.get_mut(&key).and_then(VecDeque::pop_front);
            let title = key.1;
            match k {
                Some(k) => used[k] = true,
                None => unmatched.push(fresh.len()),
            }
            fresh.push(Heading {
                level,
                range: b.range.clone(),
                title,
                depth: 0,
                id: k.map_or(0, |k| old[k].id),
            });
        }
        // Old headings start at distinct offsets, as new ones do: each is
        // matched at most once.
        let by_start: HashMap<usize, usize> = old
            .iter()
            .enumerate()
            .filter(|(k, _)| !used[*k])
            .map(|(k, h)| (h.range.start, k))
            .collect();
        for i in unmatched {
            fresh[i].id = match by_start.get(&fresh[i].range.start) {
                Some(&k) => old[k].id,
                None => self.new_id(),
            };
        }
        self.headings = fresh;
        self.set_depths();
    }

    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn set_depths(&mut self) {
        let mut stack: Vec<u8> = Vec::new();
        for h in &mut self.headings {
            while stack.last().is_some_and(|&l| l >= h.level) {
                stack.pop();
            }
            h.depth = stack.len();
            stack.push(h.level);
        }
    }

    /// The heading whose section holds byte `offset`: the last one that
    /// starts at or before it.
    pub fn at(&self, offset: usize) -> Option<usize> {
        self.headings
            .partition_point(|h| h.range.start <= offset)
            .checked_sub(1)
    }

    /// The end of heading `i`'s subtree: the index of the next heading at
    /// its depth or above (or the number of headings).
    pub fn subtree_end(&self, i: usize) -> usize {
        let Some(d) = self.headings.get(i).map(|h| h.depth) else {
            return self.headings.len();
        };
        self.headings[i + 1..]
            .iter()
            .position(|h| h.depth <= d)
            .map_or(self.headings.len(), |p| i + 1 + p)
    }
}

fn read_title(slice: &impl Fn(Range<usize>) -> Option<String>, r: Range<usize>) -> String {
    slice(r).map(|s| heading_title(&s)).unwrap_or_default()
}

/// A heading's text as rendered, from its Markdown source (one heading
/// block, ATX or setext): emphasis, code and HTML tags are dropped and
/// their text kept, links and images become their text, escapes and
/// entities are resolved, and runs of whitespace (a setext heading's line
/// breaks) become one space.
///
/// The heading is parsed on its own, so a reference link's definition is
/// not in sight: every full or collapsed reference link (`[text][ref]`,
/// `[text][]`) is taken to be defined, and shows its text, as GitHub shows
/// a defined one. A shortcut one (`[text]`) is far more often just text in
/// brackets (`# [WIP] Design`), so it keeps them.
pub fn heading_title(source: &str) -> String {
    // pulldown-cmark passes the link's own type here; the `*Unknown`
    // types it reports the link with afterwards are taken too.
    let mut defined = |l: BrokenLink<'_>| {
        matches!(
            l.link_type,
            LinkType::Reference
                | LinkType::Collapsed
                | LinkType::ReferenceUnknown
                | LinkType::CollapsedUnknown
        )
        .then_some((CowStr::Borrowed(""), CowStr::Borrowed("")))
    };
    let parser =
        Parser::new_with_broken_link_callback(source, dialect_options(), Some(&mut defined));
    let mut out = String::new();
    let mut inside = false;
    for ev in parser {
        match ev {
            Event::Start(Tag::Heading { .. }) => inside = true,
            Event::End(TagEnd::Heading(_)) => break,
            Event::Text(t) | Event::Code(t) | Event::InlineMath(t) | Event::DisplayMath(t)
                if inside =>
            {
                out.push_str(&t)
            }
            Event::SoftBreak | Event::HardBreak if inside => out.push(' '),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn outline(text: &str) -> Outline {
        Outline::build(&BlockIndex::parse(text), |r| text.get(r).map(str::to_owned))
    }

    fn summary(o: &Outline) -> Vec<(u8, usize, String)> {
        o.headings()
            .iter()
            .map(|h| (h.level, h.depth, h.title.clone()))
            .collect()
    }

    /// What a reader of the Outline sees: ids, levels and titles.
    fn shown(o: &Outline) -> Vec<(u64, u8, String)> {
        o.headings()
            .iter()
            .map(|h| (h.id, h.level, h.title.clone()))
            .collect()
    }

    #[test]
    fn titles_are_rendered_text() {
        let cases = [
            ("# Plain\n", "Plain"),
            ("## **Bold** and *it*\n", "Bold and it"),
            ("# A [link](http://x) here\n", "A link here"),
            ("# `code` ~~gone~~\n", "code gone"),
            (
                "# Escaped \\*star\\* and \\# hash\n",
                "Escaped *star* and # hash",
            ),
            ("# AT&amp;T &copy;\n", "AT&T ©"),
            ("# ![alt text](i.png) img\n", "alt text img"),
            ("# <em>html</em> tag\n", "html tag"),
            ("# Closing hashes ##\n", "Closing hashes"),
            ("Setext\none\n===\n", "Setext one"),
            ("Two\n---\n", "Two"),
            ("# Ref [link][r]\n", "Ref link"),
            ("# Collapsed [link][]\n", "Collapsed link"),
            ("# [WIP] Design\n", "[WIP] Design"),
            ("# Math $x^2$\n", "Math x^2"),
            ("# Display $$y_1$$ math\n", "Display y_1 math"),
            ("#\n", ""),
        ];
        for (src, want) in cases {
            assert_eq!(heading_title(src), want, "{src:?}");
        }
    }

    #[test]
    fn lists_top_level_headings_with_depths() {
        let text = "## Start\n\ntext\n\n# Top\n\n### Skip\n\n## Mid\n\n> # quoted\n\n- # listed\n\nSet\n===\n";
        let o = outline(text);
        assert_eq!(
            summary(&o),
            [
                (2, 0, "Start".into()),
                (1, 0, "Top".into()),
                (3, 1, "Skip".into()),
                (2, 1, "Mid".into()),
                (1, 0, "Set".into()),
            ]
        );
        assert_eq!(o.subtree_end(1), 4);
        assert_eq!(o.subtree_end(2), 3);
        assert_eq!(o.subtree_end(4), 5);
    }

    #[test]
    fn front_matter_is_not_in_the_outline() {
        let text = "---\nname: x\n---\n# Title\n\n---\nnot: fm\n---\n";
        // The later block is a rule and a heading, as it always was.
        assert_eq!(
            summary(&outline(text)),
            [(1, 0, "Title".into()), (2, 1, "not: fm".into())]
        );
        assert!(summary(&outline("+++\na = 1\n+++\n")).is_empty());
    }

    #[test]
    fn at_finds_the_section_holding_an_offset() {
        let text = "intro\n\n# A\n\nbody\n\n## B\n";
        let o = outline(text);
        assert_eq!(o.at(0), None);
        assert_eq!(o.at(text.find("# A").unwrap()), Some(0));
        assert_eq!(o.at(text.find("body").unwrap()), Some(0));
        assert_eq!(o.at(text.len()), Some(1));
    }

    #[test]
    fn changes_compose_into_one_range() {
        // "abcdef": replace "cd" by "X" -> "abXef", then insert "YY" at 0.
        let mut c = Changes::None;
        c.edit(2, 2, 1);
        assert_eq!(
            c,
            Changes::Edit {
                start: 2,
                old_end: 4,
                new_end: 3
            }
        );
        c.edit(0, 0, 2);
        // "YYabXef": old 0..4 ("abcd") is now 0..5 ("YYabX").
        assert_eq!(
            c,
            Changes::Edit {
                start: 0,
                old_end: 4,
                new_end: 5
            }
        );
        // An edit past the end of the first: "YYabXef" -> "YYabXe!"
        c.edit(6, 1, 1);
        assert_eq!(
            c,
            Changes::Edit {
                start: 0,
                old_end: 6,
                new_end: 7
            }
        );
        c.edit(usize::MAX, 1, 0);
        assert_eq!(c, Changes::All);
        // Ends past what a text can hold, from a later edit, are All too.
        let mut c = Changes::None;
        c.edit(0, 0, usize::MAX);
        c.edit(0, 0, 1);
        assert_eq!(c, Changes::All);
        let mut c = Changes::None;
        c.edit(0, usize::MAX, 0);
        c.edit(5, 0, 0);
        assert_eq!(c, Changes::All);
    }

    #[test]
    fn typing_in_a_heading_keeps_its_id_and_the_others_titles() {
        let mut text = String::from("# One\n\n# Two\n\n# Three\n");
        let mut index = BlockIndex::parse(&text);
        let mut o = Outline::build(&index, |r| text.get(r).map(str::to_owned));
        let ids: Vec<u64> = o.headings().iter().map(|h| h.id).collect();
        let at = text.find("Two").unwrap() + 3;
        text.insert_str(at, "!!");
        index.reparse(&text, at, "", 2);
        let mut c = Changes::None;
        c.edit(at, 0, 2);
        // Only the edited heading may be read.
        let reads = std::cell::RefCell::new(vec![]);
        let changed = o.update(
            &index,
            |r| {
                reads.borrow_mut().push(r.clone());
                text.get(r).map(str::to_owned)
            },
            &c,
            text.len(),
        );
        assert_eq!(changed, Changed::Titles(1..2));
        assert_eq!(reads.borrow().len(), 1);
        assert_eq!(o.headings()[1].title, "Two!!");
        assert_eq!(o.headings().iter().map(|h| h.id).collect::<Vec<_>>(), ids);
        // Typing in a paragraph reads no heading and changes nothing shown.
        text.push_str("\nbody\n");
        let at = text.len() - 1;
        index = BlockIndex::parse(&text);
        o.update(
            &index,
            |r| text.get(r).map(str::to_owned),
            &Changes::All,
            text.len(),
        );
        text.insert(at, 'x');
        index.reparse(&text, at, "", 1);
        let mut c = Changes::None;
        c.edit(at, 0, 1);
        reads.borrow_mut().clear();
        let changed = o.update(
            &index,
            |r| {
                reads.borrow_mut().push(r.clone());
                text.get(r).map(str::to_owned)
            },
            &c,
            text.len(),
        );
        assert_eq!(changed, Changed::Nothing);
        assert!(reads.borrow().is_empty());
    }

    /// PRD 3: a 5 MB, 50,000-line Document with 5,000 headings. Typing in
    /// a heading or a paragraph patches the Outline well within a frame.
    #[test]
    fn a_patch_on_a_large_document_stays_within_budget() {
        let mut text = String::new();
        for i in 0..5_000 {
            text.push_str(&format!("## Section *{i}*\n\n"));
            for _ in 0..4 {
                text.push_str(&"word ".repeat(50));
                text.push_str("\n\n");
            }
        }
        assert!(text.len() > 5_000_000 && text.lines().count() >= 50_000);
        let mut index = BlockIndex::parse(&text);
        let mut o = Outline::build(&index, |r| text.get(r).map(str::to_owned));
        assert_eq!(o.headings().len(), 5_000);
        let budget = std::time::Duration::from_millis(if cfg!(debug_assertions) { 30 } else { 2 });
        for (k, needle) in ["Section *2500*", "word word"].into_iter().enumerate() {
            // The best of a few runs, so a busy CI machine is not a failure.
            let mut best = std::time::Duration::MAX;
            let first = text.find(needle).unwrap() + 3;
            for n in 0..5 {
                let at = first + n;
                text.insert(at, 'x');
                index.reparse(&text, at, "", 1);
                let mut c = Changes::None;
                c.edit(at, 0, 1);
                let t = std::time::Instant::now();
                let changed = o.update(&index, |r| text.get(r).map(str::to_owned), &c, text.len());
                best = best.min(t.elapsed());
                assert_eq!(changed.any(), k == 0);
            }
            assert!(best < budget, "{needle:?}: {best:?} (budget {budget:?})");
        }
        assert_eq!(summary(&o), summary(&outline(&text)));
    }

    /// Edit `text` at `at` (replacing `len` bytes by `ins`) and patch `o`.
    fn edit(o: &mut Outline, text: &mut String, at: usize, len: usize, ins: &str) -> bool {
        let mut index = BlockIndex::parse(text);
        let removed = text[at..at + len].to_string();
        text.replace_range(at..at + len, ins);
        index.reparse(text, at, &removed, ins.len());
        let mut c = Changes::None;
        c.edit(at, len, ins.len());
        o.update(&index, |r| text.get(r).map(str::to_owned), &c, text.len())
            .any()
    }

    /// An edit at a heading's first byte (the Ribbon changing its level,
    /// its marker typed over) keeps its id.
    #[test]
    fn an_edit_at_a_headings_first_byte_keeps_its_id() {
        let mut text = String::from("# One\n\n# Two\n\ntext\n\n# Three\n");
        let mut o = outline(&text);
        let ids: Vec<u64> = o.headings().iter().map(|h| h.id).collect();
        let two = text.find("# Two").unwrap();
        // `#` to `##`, by inserting and by replacing the marker.
        assert!(edit(&mut o, &mut text, two, 0, "#"));
        assert_eq!(o.headings()[1].level, 2);
        assert_eq!(o.headings().iter().map(|h| h.id).collect::<Vec<_>>(), ids);
        assert!(edit(&mut o, &mut text, two, 2, "###"));
        assert_eq!(o.headings()[1].level, 3);
        assert_eq!(o.headings().iter().map(|h| h.id).collect::<Vec<_>>(), ids);
        // The whole line typed over.
        assert!(edit(&mut o, &mut text, two, "### Two".len(), "# Deux"));
        assert_eq!(o.headings()[1].title, "Deux");
        assert_eq!(o.headings().iter().map(|h| h.id).collect::<Vec<_>>(), ids);
        // Back as it was, through the same path: nothing a reader sees
        // changed.
        assert!(edit(&mut o, &mut text, two, "# Deux".len(), "# Two"));
        let before = shown(&o);
        assert!(!edit(&mut o, &mut text, two, 1, "#"));
        assert_eq!(shown(&o), before);
        // A heading typed before another, at its first byte, is new.
        assert!(edit(&mut o, &mut text, two, 0, "# New\n\n"));
        let now: Vec<u64> = o.headings().iter().map(|h| h.id).collect();
        assert_eq!(now.len(), 4);
        assert!(!ids.contains(&now[1]));
        assert_eq!([now[0], now[2], now[3]], [ids[0], ids[1], ids[2]]);
    }

    #[test]
    fn a_rebuild_keeps_ids_by_level_and_title() {
        let text = "# A\n\n## B\n\n## B\n";
        let o0 = outline(text);
        let mut o = o0.clone();
        let text2 = "# New\n\n# A\n\n## B\n\n## B\n";
        let index = BlockIndex::parse(text2);
        o.update(
            &index,
            |r| text2.get(r).map(str::to_owned),
            &Changes::All,
            text2.len(),
        );
        let ids: Vec<u64> = o.headings().iter().map(|h| h.id).collect();
        let old: Vec<u64> = o0.headings().iter().map(|h| h.id).collect();
        assert_eq!(&ids[1..], &old[..]);
        assert!(!old.contains(&ids[0]));
        // A title changed in place (an undo) keeps its id by its offset.
        let text3 = "# New\n\n# Ay\n\n## B\n\n## B\n";
        let index = BlockIndex::parse(text3);
        o.update(
            &index,
            |r| text3.get(r).map(str::to_owned),
            &Changes::All,
            text3.len(),
        );
        assert_eq!(o.headings()[1].id, old[0]);
    }

    /// An undo of a level change reads every heading again: the heading
    /// keeps its id by its offset, as the forward edit kept it.
    #[test]
    fn a_rebuild_keeps_the_id_of_a_heading_whose_level_changed() {
        let before = "# One\n\n## Two\n\n#### Three\n\n# Four\n";
        let mut text = String::from(before);
        let mut o = outline(&text);
        let ids: Vec<u64> = o.headings().iter().map(|h| h.id).collect();
        // The Ribbon makes `## Two` a level 3 heading: patched, same ids.
        let two = text.find("## Two").unwrap();
        assert!(edit(&mut o, &mut text, two, 2, "###"));
        assert_eq!(o.headings()[1].level, 3);
        assert_eq!(o.headings().iter().map(|h| h.id).collect::<Vec<_>>(), ids);
        // Undo: the text as it was, every heading read again.
        let index = BlockIndex::parse(before);
        let changed = o.update(
            &index,
            |r| before.get(r).map(str::to_owned),
            &Changes::All,
            before.len(),
        );
        assert_eq!(changed, Changed::Headings);
        assert_eq!(o.headings()[1].level, 2);
        assert_eq!(o.headings().iter().map(|h| h.id).collect::<Vec<_>>(), ids);
        // A level and a title changed at once keep it too.
        let after = "# One\n\n### Deux\n\n#### Three\n\n# Four\n";
        let index = BlockIndex::parse(after);
        o.update(
            &index,
            |r| after.get(r).map(str::to_owned),
            &Changes::All,
            after.len(),
        );
        assert_eq!(o.headings().iter().map(|h| h.id).collect::<Vec<_>>(), ids);
    }

    fn piece() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec![
            "# ",
            "## ",
            "### ",
            "text",
            " *em*",
            " [l](u)",
            "\\#",
            "\n",
            "\n\n",
            "===\n",
            "---\n",
            "- ",
            "> ",
            "```\n",
            "| a | b |\n|---|---|\n",
            "    ",
            "<div>\n",
            "`",
            "...\n",
            "+++\n",
            "a: 1\n",
        ])
    }

    fn doc() -> impl Strategy<Value = String> {
        // Often starting as Front Matter might.
        let lead = prop::sample::select(vec!["", "", "---\n", "---\na: 1\n", "+++\n"]);
        (lead, prop::collection::vec(piece(), 0..30))
            .prop_map(|(lead, v)| lead.to_string() + &v.concat())
    }

    /// `changed` says truly what changed from `before` to `after`.
    fn check_changed(
        changed: &Changed,
        before: &[(u64, u8, String)],
        after: &[(u64, u8, String)],
    ) -> Result<(), TestCaseError> {
        match changed {
            Changed::Nothing => prop_assert_eq!(before, after),
            Changed::Titles(r) => {
                prop_assert_eq!(before.len(), after.len());
                prop_assert!(!r.is_empty() && r.end <= after.len());
                for (i, (b, a)) in before.iter().zip(after).enumerate() {
                    prop_assert_eq!((b.0, b.1), (a.0, a.1));
                    if !r.contains(&i) {
                        prop_assert_eq!(&b.2, &a.2);
                    }
                }
                prop_assert!(before[r.clone()] != after[r.clone()]);
            }
            Changed::Headings => prop_assert!(before != after),
        }
        Ok(())
    }

    proptest! {
        /// After any series of edits, the patched Outline has exactly the
        /// headings, levels, depths and titles of one built from scratch.
        #[test]
        fn update_matches_a_full_build(
            text in doc(),
            edits in prop::collection::vec((any::<prop::sample::Index>(), 0usize..12, piece()), 1..6),
            batch in 1usize..4,
        ) {
            let mut text = text;
            let mut index = BlockIndex::parse(&text);
            let mut o = outline(&text);
            let mut changes = Changes::None;
            for (n, (at, len, ins)) in edits.into_iter().enumerate() {
                let mut s = at.index(text.len() + 1);
                while !text.is_char_boundary(s) { s -= 1; }
                let mut e = (s + len).min(text.len());
                while !text.is_char_boundary(e) { e -= 1; }
                let removed = text[s..e].to_string();
                text.replace_range(s..e, ins);
                index.reparse(&text, s, &removed, ins.len());
                changes.edit(s, removed.len(), ins.len());
                // Several edits may be recorded before an update.
                if (n + 1) % batch == 0 {
                    let before = shown(&o);
                    let changed = o.update(&index, |r| text.get(r).map(str::to_owned), &changes, text.len());
                    changes = Changes::None;
                    prop_assert_eq!(summary(&o), summary(&outline(&text)), "{:?}", text);
                    check_changed(&changed, &before, &shown(&o))?;
                }
            }
            let before = shown(&o);
            let changed = o.update(&index, |r| text.get(r).map(str::to_owned), &changes, text.len());
            prop_assert_eq!(summary(&o), summary(&outline(&text)), "{:?}", text);
            check_changed(&changed, &before, &shown(&o))?;
            let mut ids: Vec<u64> = o.headings().iter().map(|h| h.id).collect();
            ids.sort_unstable();
            ids.dedup();
            prop_assert_eq!(ids.len(), o.headings().len(), "ids are unique");
            let ranges: Vec<_> = o.headings().iter().map(|h| h.range.clone()).collect();
            let want: Vec<_> = outline(&text).headings().iter().map(|h| h.range.clone()).collect();
            prop_assert_eq!(ranges, want);
        }
    }
}
