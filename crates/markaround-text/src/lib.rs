//! Lossless text buffer (ADR-0002): the file's bytes are the document.
//!
//! `Buffer::open` splits the BOM off and records it; the rope holds the rest
//! verbatim (including any `\r\n`). `save_bytes` reproduces the original bytes
//! exactly when no edits were made.

pub mod agent;
pub mod files;
pub mod journal;
pub mod journal_writer;
pub mod left_behind;

use ropey::Rope;
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete, UnicodeSegmentation};

/// Source of `Buffer::revision` values, shared by every Buffer so a value
/// never repeats within the process.
static REVISIONS: AtomicU64 = AtomicU64::new(1);

fn next_revision() -> u64 {
    REVISIONS.fetch_add(1, Ordering::Relaxed)
}

const BOM: &[u8] = b"\xEF\xBB\xBF";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    CrLf,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::Lf => "\n",
            LineEnding::CrLf => "\r\n",
        }
    }

    /// Predominant line ending in `text`; LF on a tie or when there are none.
    pub fn detect(text: &str) -> Self {
        let (mut lf, mut crlf) = (0usize, 0usize);
        let b = text.as_bytes();
        for (i, &c) in b.iter().enumerate() {
            if c == b'\n' {
                if i > 0 && b[i - 1] == b'\r' {
                    crlf += 1;
                } else {
                    lf += 1;
                }
            }
        }
        if crlf > lf {
            LineEnding::CrLf
        } else {
            LineEnding::Lf
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum OpenError {
    /// UTF-16 (with a BOM or without: then valid UTF-8 full of NULs), a
    /// NUL anywhere, or invalid UTF-8: caller opens read-only in Source
    /// Mode.
    NotUtf8,
}

/// A Buffer's text at one moment: later edits to the Buffer do not reach
/// it.
#[derive(Debug, Clone)]
pub struct Snapshot {
    rope: Rope,
    bom: bool,
}

impl Snapshot {
    /// The text, without its byte order mark.
    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    /// The Document's bytes, piece by piece: what `Buffer::save_bytes`
    /// gave at that moment.
    pub fn saved_chunks(&self) -> impl Iterator<Item = &[u8]> {
        let bom = self.bom.then_some(BOM);
        bom.into_iter().chain(self.rope.chunks().map(str::as_bytes))
    }
}

#[derive(Debug, Clone)]
pub struct Buffer {
    rope: Rope,
    bom: bool,
    line_ending: LineEnding,
    undo: Vec<Group>,
    redo: Vec<Group>,
    open_group: Vec<Edit>,
    /// Ids are unique and never reused, so "dirty" is exact across undo/redo.
    next_id: u64,
    saved_id: u64,
    /// Changes with every change to the text; see `revision`.
    revision: u64,
    /// The latest text changes, oldest first, so offsets kept elsewhere
    /// (another view's caret) can follow them: see `map_offsets`.
    changes: VecDeque<Change>,
    /// The revision before the oldest change in `changes`.
    changes_base: u64,
}

/// One splice: where, how many bytes it removes, and what it inserts.
type Splice<'a> = (usize, usize, &'a str);

/// How many splices at once are made in one pass (`Buffer::splice_all`).
#[cfg(not(test))]
fn batch_from() -> usize {
    64
}

#[cfg(test)]
thread_local! {
    /// `batch_from`, which a test may change to compare the two ways.
    static BATCH_FROM: std::cell::Cell<usize> = const { std::cell::Cell::new(64) };
}

#[cfg(test)]
fn batch_from() -> usize {
    BATCH_FROM.with(|b| b.get())
}

/// `splices`, made in order each in the text the ones before left, as
/// spans of the text before any of them, in text order (a tie in the
/// order made), each with its index: `None` unless they all run right to
/// left (each ends at or before the start of the one before) or all left
/// to right (each starts at or after the end of what the one before
/// inserted).
fn disjoint_spans(splices: &[Splice]) -> Option<Vec<(Range<usize>, usize)>> {
    let leftward = splices
        .windows(2)
        .all(|w| matches!(w, [a, b] if b.0.checked_add(b.1).is_some_and(|e| e <= a.0)));
    if leftward {
        // Each is left of the ones before, which never moved it.
        return Some(
            splices
                .iter()
                .enumerate()
                .rev()
                .map(|(i, &(start, len, _))| (start..start + len, i))
                .collect(),
        );
    }
    // Rightward: each is where it was, less what the ones before grew by.
    let mut grown: isize = 0;
    let mut end = 0;
    let mut out = Vec::with_capacity(splices.len());
    for (i, &(start, len, with)) in splices.iter().enumerate() {
        let at = start.checked_add_signed(grown.checked_neg()?)?;
        if at < end {
            return None;
        }
        end = at.checked_add(len)?;
        out.push((at..end, i));
        grown += with.len() as isize - len as isize;
    }
    Some(out)
}

/// How many text changes `map_offsets` can follow back.
const CHANGE_LOG: usize = 256;

/// One change to the text and the revision it made: one or more pieces,
/// each in the text as the pieces before it left it. A whole undo step, or
/// an Agent Edit, is one change however many pieces it has, so other
/// views can follow it (`map_offsets`) however large it is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Change {
    revision: u64,
    pieces: Vec<Piece>,
}

/// One replaced span, by position and lengths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Piece {
    start: usize,
    removed: usize,
    inserted: usize,
}

/// One undo step.
#[derive(Debug, Clone)]
struct Group {
    id: u64,
    edits: Vec<Edit>,
    /// The file format before and after, when the group changed it (only a
    /// reload can).
    format: Option<(Format, Format)>,
}

/// What a Document's bytes carry besides its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Format {
    bom: bool,
    line_ending: LineEnding,
}

/// One replaced span: the `removed` text that started at `start` is now
/// `inserted_len` bytes there, and the text around it is as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replaced {
    pub start: usize,
    pub removed: String,
    pub inserted_len: usize,
}

impl Replaced {
    /// Where an offset of the text before is in the text after: one inside
    /// what was replaced goes to the end of what replaced it.
    pub fn carry(&self, offset: usize) -> usize {
        let old_end = self.start.saturating_add(self.removed.len());
        let new_end = self.start.saturating_add(self.inserted_len);
        if offset <= self.start {
            offset
        } else if offset >= old_end {
            (offset - old_end).saturating_add(new_end)
        } else {
            new_end
        }
    }
}

/// What an operation did to the text, however many edits it made, for
/// callers that keep something read from the text in step with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextChange {
    /// Nothing, as when only the file format changed.
    None,
    /// One span, which holds every edit made.
    Span(Replaced),
    /// Edits too far apart, or over too much of the text, to be worth
    /// following as one span: reading the text again costs no more.
    Wide,
}

/// An undo, a redo or a cancelled group, done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reverted {
    /// Where the caret goes.
    pub caret: usize,
    pub change: TextChange,
}

/// How much text several edits may leave untouched between them and still
/// be reported as one span. A span no longer than this is always reported,
/// a longer one only while it is at most half of the text.
const SPREAD: usize = 64 * 1024;

/// A byte range that is out of bounds, inverted, or not on a char boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeError;

/// One applied text change, stored so it can be inverted.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Edit {
    start: usize,
    removed: String,
    inserted: String,
}

impl Buffer {
    pub fn new() -> Self {
        Self::from_parts(Rope::new(), false, LineEnding::Lf)
    }

    pub fn open(bytes: &[u8]) -> Result<Self, OpenError> {
        let (bom, text) = split_bom(bytes)?;
        Ok(Self::from_parts(
            Rope::from_str(text),
            bom,
            LineEnding::detect(text),
        ))
    }

    fn from_parts(rope: Rope, bom: bool, line_ending: LineEnding) -> Self {
        let revision = next_revision();
        Self {
            rope,
            bom,
            line_ending,
            undo: vec![],
            redo: vec![],
            open_group: vec![],
            next_id: 1,
            saved_id: 0,
            revision,
            changes: VecDeque::new(),
            changes_base: revision,
        }
    }

    pub fn save_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.rope.len_bytes() + BOM.len());
        for chunk in self.snapshot().saved_chunks() {
            out.extend_from_slice(chunk);
        }
        out
    }

    pub fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    pub fn has_bom(&self) -> bool {
        self.bom
    }

    /// A value that changes whenever the text changes (an edit, undo, redo
    /// or reload) and is never shared by two different texts in this
    /// process, even across Buffers. A cache keyed on it cannot go stale.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    pub fn text(&self) -> String {
        self.rope.to_string()
    }

    /// The text as it is now, taken in O(1) (the rope's nodes are shared,
    /// not copied), to read later or on another thread.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            rope: self.rope.clone(),
            bom: self.bom,
        }
    }

    fn check_range(&self, range: &Range<usize>) -> Result<(), RangeError> {
        let ok = |o: usize| {
            o <= self.rope.len_bytes() && self.rope.char_to_byte(self.rope.byte_to_char(o)) == o
        };
        if range.start <= range.end && ok(range.start) && ok(range.end) {
            Ok(())
        } else {
            Err(RangeError)
        }
    }

    /// Replace a byte range, recording it in the open undo group. Both ends
    /// must be in bounds and on char boundaries, otherwise nothing changes.
    pub fn replace(&mut self, range: Range<usize>, with: &str) -> Result<Replaced, RangeError> {
        self.check_range(&range)?;
        let removed = self.raw_replace(range.clone(), with);
        self.redo.clear();
        self.open_group.push(Edit {
            start: range.start,
            removed: removed.clone(),
            inserted: with.to_string(),
        });
        Ok(Replaced {
            start: range.start,
            removed,
            inserted_len: with.len(),
        })
    }

    /// What making `splices`, in order, will do to the text as it is now:
    /// asked before they are made, while the text they remove is there.
    fn change_of(&self, splices: &[Splice]) -> TextChange {
        // Bytes `start..old_end` of the text now become `start..new_end`.
        let mut span: Option<(usize, usize, usize)> = None;
        let mut removed = 0usize;
        for &(at, len, with) in splices {
            removed = removed.saturating_add(len);
            let end = at + len;
            let (start, old_end, new_end) = span.unwrap_or((at, end, end));
            // Text past `new_end` is still the old text past `old_end`.
            let to = new_end.max(end);
            span = Some((
                start.min(at),
                old_end + (to - new_end),
                to - len + with.len(),
            ));
        }
        let Some((start, old_end, new_end)) = span else {
            return TextChange::None;
        };
        let (old_span, new_span) = (old_end - start, new_end - start);
        let old_len = self.len_bytes();
        let new_len = old_len - old_span + new_span;
        let most = |span: usize, len: usize| span > SPREAD && span > len / 2;
        if old_span > removed.saturating_add(SPREAD)
            || most(old_span, old_len)
            || most(new_span, new_len)
        {
            return TextChange::Wide;
        }
        match self.slice(start..old_end) {
            Some(removed) => TextChange::Span(Replaced {
                start,
                removed,
                inserted_len: new_span,
            }),
            None => TextChange::Wide,
        }
    }

    /// Replace several byte ranges as one undo step of their own, closing
    /// any open group before and after. `edits` are in the text as it is
    /// now, sorted and not overlapping (an empty range may touch its
    /// neighbours but not share another empty range's position); each end
    /// in bounds and on a char boundary. Otherwise nothing changes. Other
    /// views follow it as one change (`map_offsets`).
    pub fn replace_all(
        &mut self,
        edits: &[(Range<usize>, &str)],
    ) -> Result<TextChange, RangeError> {
        // Many ranges are checked against one copy of the text, which the
        // one-pass splice then reads too, not looked up in the rope each.
        let text = (edits.len() >= batch_from()).then(|| self.rope.to_string());
        for (i, (r, _)) in edits.iter().enumerate() {
            match &text {
                Some(t) => {
                    if !(r.start <= r.end
                        && t.is_char_boundary(r.start)
                        && t.is_char_boundary(r.end))
                    {
                        return Err(RangeError);
                    }
                }
                None => self.check_range(r)?,
            }
            if let Some((p, _)) = i.checked_sub(1).and_then(|j| edits.get(j)) {
                if r.start < p.end || (r.start == p.start && p.is_empty() && r.is_empty()) {
                    return Err(RangeError);
                }
            }
        }
        if edits.is_empty() {
            return Ok(TextChange::None);
        }
        self.commit_group();
        let mut log = Vec::with_capacity(edits.len());
        // Right to left, so each range is still where it was given.
        let splices: Vec<Splice> = edits
            .iter()
            .rev()
            .map(|(r, with)| (r.start, r.len(), *with))
            .collect();
        let change = self.change_of(&splices);
        let removed = self.splice_all(&splices, &mut log, true, text);
        for ((r, with), removed) in edits.iter().rev().zip(removed) {
            self.open_group.push(Edit {
                start: r.start,
                removed,
                inserted: (*with).to_string(),
            });
        }
        self.log_change(log);
        self.redo.clear();
        self.commit_group();
        Ok(change)
    }

    fn raw_replace(&mut self, range: Range<usize>, with: &str) -> String {
        let mut log = Vec::with_capacity(1);
        let removed = self.splice(range, with, &mut log);
        self.log_change(log);
        removed
    }

    /// Replace a range in the rope, adding the piece to `log`; the caller
    /// records `log` as one change (`log_change`).
    fn splice(&mut self, range: Range<usize>, with: &str, log: &mut Vec<Piece>) -> String {
        let s = self.rope.byte_to_char(range.start);
        let e = self.rope.byte_to_char(range.end);
        let removed = self.rope.slice(s..e).to_string();
        self.rope.remove(s..e);
        self.rope.insert(s, with);
        log.push(Piece {
            start: range.start,
            removed: removed.len(),
            inserted: with.len(),
        });
        removed
    }

    /// Make `splices` in order, each in the text as the ones before it left
    /// it, adding their pieces to `log` as `splice` would, and give what
    /// each removed (nothing, unless `removed`). Many splices that run
    /// right to left, or left to right, without overlapping (Replace All,
    /// its Undo and its Redo) are made in one pass over the text, which is
    /// rebuilt once instead of edited once each; anything else, or a range
    /// off a char boundary, is spliced one at a time. A property test holds
    /// the two to the same text, log and undo history. `text` is the text
    /// now, if the caller has it.
    fn splice_all(
        &mut self,
        splices: &[Splice],
        log: &mut Vec<Piece>,
        removed: bool,
        text: Option<String>,
    ) -> Vec<String> {
        if splices.len() >= batch_from() {
            if let Some(out) = self.rebuild(splices, log, removed, text) {
                return out;
            }
        }
        splices
            .iter()
            .map(|&(start, len, with)| {
                let r = self.splice(start..start + len, with, log);
                if removed {
                    r
                } else {
                    String::new()
                }
            })
            .collect()
    }

    /// `splice_all` in one pass: `None`, changing nothing, unless the
    /// splices are disjoint spans of the text now (`disjoint_spans`) on
    /// char boundaries.
    fn rebuild(
        &mut self,
        splices: &[Splice],
        log: &mut Vec<Piece>,
        removed: bool,
        text: Option<String>,
    ) -> Option<Vec<String>> {
        let spans = disjoint_spans(splices)?;
        let old = text.unwrap_or_else(|| self.rope.to_string());
        let grown: isize = splices
            .iter()
            .map(|&(_, len, with)| with.len() as isize - len as isize)
            .sum();
        let mut new = String::with_capacity(old.len().saturating_add_signed(grown));
        let mut out = vec![String::new(); if removed { splices.len() } else { 0 }];
        let mut at = 0;
        for (r, i) in spans {
            let &(_, _, with) = splices.get(i)?;
            new.push_str(old.get(at..r.start)?);
            let gone = old.get(r.clone())?;
            if let Some(o) = out.get_mut(i) {
                *o = gone.to_string();
            }
            new.push_str(with);
            at = r.end;
        }
        new.push_str(old.get(at..)?);
        self.rope = Rope::from_str(&new);
        log.extend(splices.iter().map(|&(start, len, with)| Piece {
            start,
            removed: len,
            inserted: with.len(),
        }));
        Some(out)
    }

    /// Record `pieces`, made in order, as one change with a new revision.
    fn log_change(&mut self, pieces: Vec<Piece>) {
        if pieces.is_empty() {
            return;
        }
        self.revision = next_revision();
        if self.changes.len() == CHANGE_LOG {
            if let Some(old) = self.changes.pop_front() {
                self.changes_base = old.revision;
            }
        }
        self.changes.push_back(Change {
            revision: self.revision,
            pieces,
        });
    }

    /// Carry byte offsets taken at `revision` through every text change
    /// since, onto caret positions in the current text. Text inserted at an
    /// offset goes before it; an offset in text that was replaced lands
    /// where the replacement starts. False when the
    /// changes since `revision` are no longer known (too many, or another
    /// Buffer's revision): the offsets are then only clamped into the text,
    /// and the caller should treat them as approximate.
    pub fn map_offsets(&self, revision: u64, offsets: &mut [usize]) -> bool {
        self.map_offsets_biased(revision, offsets, false)
    }

    /// `map_offsets`, except that text inserted at an offset goes after
    /// it: the offset stays at the start of the insertion (a scroll anchor
    /// at the top line's start keeps text typed or pasted there in view).
    pub fn map_offsets_before(&self, revision: u64, offsets: &mut [usize]) -> bool {
        self.map_offsets_biased(revision, offsets, true)
    }

    /// How far into `changes` the changes since `revision` start; None
    /// when they are not known. Revisions come from one counter shared by
    /// every Buffer, so only a revision this Buffer made is known: the
    /// base, or one in the log.
    fn changes_after(&self, revision: u64) -> Option<usize> {
        if revision == self.changes_base {
            Some(0)
        } else {
            self.changes
                .iter()
                .position(|c| c.revision == revision)
                .map(|i| i + 1)
        }
    }

    /// Every replaced span since `revision`, in the order made, as
    /// (start, removed length, inserted length), each in the text as the
    /// ones before it left it: for ranges kept elsewhere that need more
    /// than `map_offsets`. None when the changes are no longer known.
    pub fn edits_since(
        &self,
        revision: u64,
    ) -> Option<impl Iterator<Item = (usize, usize, usize)> + '_> {
        let from = self.changes_after(revision)?;
        Some(
            self.changes
                .iter()
                .skip(from)
                .flat_map(|c| &c.pieces)
                .map(|p| (p.start, p.removed, p.inserted)),
        )
    }

    /// How many replaced spans `edits_since(revision)` would give, without
    /// listing them.
    pub fn edit_count_since(&self, revision: u64) -> Option<usize> {
        let from = self.changes_after(revision)?;
        Some(self.changes.iter().skip(from).map(|c| c.pieces.len()).sum())
    }

    fn map_offsets_biased(&self, revision: u64, offsets: &mut [usize], before: bool) -> bool {
        let since = self.changes_after(revision);
        for c in self
            .changes
            .iter()
            .skip(since.unwrap_or(self.changes.len()))
            .flat_map(|c| &c.pieces)
        {
            let end = c.start.saturating_add(c.removed);
            for o in offsets.iter_mut() {
                if before && c.removed == 0 && *o == c.start {
                    continue;
                }
                if *o >= end {
                    *o = (*o - c.removed).saturating_add(c.inserted);
                } else if *o > c.start {
                    *o = c.start;
                }
            }
        }
        for o in offsets.iter_mut() {
            *o = self.caret_floor(*o);
        }
        since.is_some()
    }

    /// The caret position at or before byte `offset`, which may be past
    /// the end, inside a character, or between the CR and LF of a CRLF.
    pub fn caret_floor(&self, offset: usize) -> usize {
        let mut o = offset.min(self.rope.len_bytes());
        // Back onto a char boundary: the char holding `o` starts there.
        o = self.rope.char_to_byte(self.rope.byte_to_char(o));
        if !self.is_caret_boundary(o) {
            o = self.prev_char(o);
        }
        o
    }

    /// Text in a byte range, without copying the whole document.
    pub fn slice(&self, range: Range<usize>) -> Option<String> {
        self.check_range(&range).ok()?;
        Some(self.rope.byte_slice(range).to_string())
    }

    /// The bytes from `offset` on, without copying the text: for a quick
    /// look at what starts there. Empty from the end on.
    pub fn bytes_from(&self, offset: usize) -> impl Iterator<Item = u8> + '_ {
        self.rope.bytes_at(offset.min(self.rope.len_bytes()))
    }

    /// Where the text says `pair`, two different ASCII characters, in
    /// order.
    pub fn positions_of(&self, pair: [u8; 2]) -> impl Iterator<Item = usize> + '_ {
        let mut base = 0;
        // The chunk before ended in the first of the two.
        let mut open = false;
        self.rope.chunks().flat_map(move |c| {
            let (at, b) = (base, c.as_bytes());
            let across = (open && b.first() == Some(&pair[1])).then(|| at - 1);
            if let Some(last) = b.last() {
                open = *last == pair[0];
            }
            base += b.len();
            let first = char::from(pair[0]);
            let within = c.match_indices(first).map(|(i, _)| i);
            let within = within.filter(move |i| b.get(i + 1) == Some(&pair[1]));
            across.into_iter().chain(within.map(move |i| at + i))
        })
    }

    /// Close the current undo group (word boundary, ~300 ms pause, a caret
    /// move, a save, or a table edit). Each group is one undo step.
    pub fn commit_group(&mut self) {
        if !self.open_group.is_empty() {
            let id = self.next_id;
            self.next_id += 1;
            self.undo.push(Group {
                id,
                edits: std::mem::take(&mut self.open_group),
                format: None,
            });
        }
    }

    fn current_id(&self) -> u64 {
        if !self.open_group.is_empty() {
            return u64::MAX;
        }
        self.undo.last().map_or(0, |g| g.id)
    }

    /// Revert and drop the edits made since the last `commit_group`, as if
    /// they never happened (a cancelled IME composition). The caret goes
    /// where the first of them started; `None` if there were none. The
    /// redo history those edits cleared is not restored.
    pub fn cancel_open_group(&mut self) -> Option<Reverted> {
        let edits = std::mem::take(&mut self.open_group);
        let caret = edits.first()?.start;
        let change = self.revert(&edits);
        Some(Reverted { caret, change })
    }

    /// Take `edits`, the latest made, back out of the text.
    fn revert(&mut self, edits: &[Edit]) -> TextChange {
        let splices: Vec<Splice> = edits
            .iter()
            .rev()
            .map(|e| (e.start, e.inserted.len(), e.removed.as_str()))
            .collect();
        self.make(&splices)
    }

    /// Make `splices` in order, as one change.
    fn make(&mut self, splices: &[Splice]) -> TextChange {
        let change = self.change_of(splices);
        let mut log = Vec::with_capacity(splices.len());
        self.splice_all(splices, &mut log, false, None);
        self.log_change(log);
        change
    }

    /// Record that the current content is what is on disk.
    pub fn mark_saved(&mut self) {
        self.commit_group();
        self.saved_id = self.current_id();
    }

    fn format(&self) -> Format {
        Format {
            bom: self.bom,
            line_ending: self.line_ending,
        }
    }

    fn set_format(&mut self, f: Format) {
        self.bom = f.bom;
        self.line_ending = f.line_ending;
    }

    /// Replace the whole Document with `bytes` read from disk, as one undo
    /// step that leaves the buffer clean (PRD 4.1: an external reload is one
    /// undoable step). Only the span that differs is replaced, so undo
    /// history before it stays valid and callers can treat it as one edit.
    /// Bytes that are not UTF-8 text are refused and nothing changes.
    pub fn reload(&mut self, bytes: &[u8]) -> Result<TextChange, OpenError> {
        let (bom, text) = split_bom(bytes)?;
        let new_format = Format {
            bom,
            line_ending: LineEnding::detect(text),
        };
        self.commit_group();
        let old = self.rope.to_string();
        let (a, b) = (old.as_bytes(), text.as_bytes());
        // The changed span's ends must be char boundaries and must not split
        // a CRLF in either text, so carets returned by undo/redo are valid.
        let bad = |i: usize, j: usize| {
            !old.is_char_boundary(i)
                || !text.is_char_boundary(j)
                || splits_crlf(a, i)
                || splits_crlf(b, j)
        };
        let mut pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
        while bad(pre, pre) {
            pre -= 1;
        }
        let room = a.len().min(b.len()) - pre;
        let mut suf = a
            .iter()
            .rev()
            .zip(b.iter().rev())
            .take(room)
            .take_while(|(x, y)| x == y)
            .count();
        while bad(a.len() - suf, b.len() - suf) {
            suf -= 1;
        }
        let (start, old_end, new_end) = (pre, a.len() - suf, b.len() - suf);
        let changed = start != old_end || start != new_end;
        let format = (self.format() != new_format).then(|| (self.format(), new_format));
        let mut change = TextChange::None;
        if changed || format.is_some() {
            let mut edits = vec![];
            if changed {
                // In bounds and on char boundaries, by construction above.
                let inserted = text.get(start..new_end).unwrap_or_default().to_string();
                let removed = self.raw_replace(start..old_end, &inserted);
                change = TextChange::Span(Replaced {
                    start,
                    removed: removed.clone(),
                    inserted_len: inserted.len(),
                });
                edits.push(Edit {
                    start,
                    removed,
                    inserted,
                });
            }
            self.set_format(new_format);
            self.redo.clear();
            let id = self.next_id;
            self.next_id += 1;
            self.undo.push(Group { id, edits, format });
        }
        self.saved_id = self.current_id();
        Ok(change)
    }

    /// Record that the content differs from disk (e.g. recovered from a journal).
    pub fn mark_unsaved(&mut self) {
        self.saved_id = u64::MAX - 1;
    }

    /// True when the content differs from what was last saved. Undoing back
    /// to the saved state makes the buffer clean again.
    pub fn is_dirty(&self) -> bool {
        self.current_id() != self.saved_id
    }

    /// Undo one group. The caret given is on a caret boundary (an edit may
    /// end between a `\r` and a `\n`).
    pub fn undo(&mut self) -> Option<Reverted> {
        self.commit_group();
        let group = self.undo.pop()?;
        let caret = group.edits.first().map_or(0, |e| e.start + e.removed.len());
        let change = self.revert(&group.edits);
        if let Some((before, _)) = group.format {
            self.set_format(before);
        }
        self.redo.push(group);
        let caret = self.caret_floor(caret);
        Some(Reverted { caret, change })
    }

    /// Make the last group undone again. The caret is as `undo` gives it.
    pub fn redo(&mut self) -> Option<Reverted> {
        if self.redo.is_empty() {
            return None; // keep the open typing group intact
        }
        self.commit_group();
        let group = self.redo.pop()?;
        let caret = group.edits.last().map_or(0, |e| e.start + e.inserted.len());
        let splices: Vec<Splice> = group
            .edits
            .iter()
            .map(|e| (e.start, e.removed.len(), e.inserted.as_str()))
            .collect();
        let change = self.make(&splices);
        if let Some((_, after)) = group.format {
            self.set_format(after);
        }
        self.undo.push(group);
        let caret = self.caret_floor(caret);
        Some(Reverted { caret, change })
    }

    pub fn len_lines(&self) -> usize {
        self.rope.len_lines()
    }

    /// The byte length of each line in `lines`, its terminator included,
    /// in one pass (no per-line lookup).
    pub fn line_lens(&self, lines: std::ops::Range<usize>) -> impl Iterator<Item = usize> + '_ {
        let n = lines.end.min(self.len_lines()).saturating_sub(lines.start);
        self.rope
            .lines_at(lines.start.min(self.len_lines()))
            .take(n)
            .map(|l| l.len_bytes())
    }

    /// Text of `line` without its line terminator.
    pub fn line_text(&self, line: usize) -> String {
        let mut l = self.rope.line(line).to_string();
        l.truncate(l.trim_end_matches(['\n', '\r']).len());
        l
    }

    pub fn line_of(&self, offset: usize) -> usize {
        self.rope.byte_to_line(offset)
    }

    /// Byte offset of the start of `line`.
    pub fn line_start(&self, line: usize) -> usize {
        self.rope.line_to_byte(line)
    }

    /// Byte offset of the end of `line`, before its terminator.
    pub fn line_end(&self, line: usize) -> usize {
        self.line_start(line) + self.line_text(line).len()
    }

    pub fn prev_char(&self, offset: usize) -> usize {
        if offset == 0 {
            return 0;
        }
        let c = self.rope.byte_to_char(offset);
        // Treat CRLF as one step.
        let step = if c >= 2 && self.rope.char(c - 1) == '\n' && self.rope.char(c - 2) == '\r' {
            2
        } else {
            1
        };
        self.rope.char_to_byte(c - step)
    }

    pub fn next_char(&self, offset: usize) -> usize {
        let c = self.rope.byte_to_char(offset);
        if c >= self.rope.len_chars() {
            return offset;
        }
        let step = if self.rope.char(c) == '\r'
            && c + 1 < self.rope.len_chars()
            && self.rope.char(c + 1) == '\n'
        {
            2
        } else {
            1
        };
        self.rope.char_to_byte(c + step)
    }

    /// Where a caret at `offset` moves left (and Backspace deletes back
    /// to): the start of the extended grapheme cluster before it, so an
    /// emoji with its modifiers, a flag, a ZWJ sequence, a letter with its
    /// combining marks or a CRLF is one step. Only the rope's chunks around
    /// `offset` are read, however long the line. An offset inside a char
    /// is first moved down onto its start.
    ///
    /// This is the caret's unit only: offsets from elsewhere (agent edits,
    /// find and replace, tables) need only be on a char boundary
    /// (`is_caret_boundary`).
    pub fn prev_grapheme(&self, offset: usize) -> usize {
        let o = self.char_floor(offset);
        if o == 0 {
            return 0;
        }
        let mut cursor = GraphemeCursor::new(o, self.rope.len_bytes(), true);
        let (mut chunk, mut chunk_start, _, _) = self.rope.chunk_at_byte(o);
        loop {
            match cursor.prev_boundary(chunk, chunk_start) {
                Ok(Some(b)) => return b,
                Ok(None) => return 0,
                Err(GraphemeIncomplete::PrevChunk) if chunk_start > 0 => {
                    (chunk, chunk_start, _, _) = self.rope.chunk_at_byte(chunk_start - 1);
                }
                Err(GraphemeIncomplete::PreContext(n)) if n > 0 => {
                    let (c, s, _, _) = self.rope.chunk_at_byte(n - 1);
                    cursor.provide_context(c, s);
                }
                Err(_) => return self.prev_char(o),
            }
        }
    }

    /// Where a caret at `offset` moves right (and Delete deletes to): the
    /// end of the extended grapheme cluster after it, as `prev_grapheme`
    /// goes left. At the end, the end.
    pub fn next_grapheme(&self, offset: usize) -> usize {
        let o = self.char_floor(offset);
        let len = self.rope.len_bytes();
        if o >= len {
            return len;
        }
        let mut cursor = GraphemeCursor::new(o, len, true);
        let (mut chunk, mut chunk_start, _, _) = self.rope.chunk_at_byte(o);
        loop {
            match cursor.next_boundary(chunk, chunk_start) {
                Ok(Some(b)) => return b,
                Ok(None) => return len,
                Err(GraphemeIncomplete::NextChunk) if chunk_start + chunk.len() < len => {
                    (chunk, chunk_start, _, _) = self.rope.chunk_at_byte(chunk_start + chunk.len());
                }
                Err(GraphemeIncomplete::PreContext(n)) if n > 0 => {
                    let (c, s, _, _) = self.rope.chunk_at_byte(n - 1);
                    cursor.provide_context(c, s);
                }
                Err(_) => return self.next_char(o),
            }
        }
    }

    /// True if `offset` is a char boundary that does not split an extended
    /// grapheme cluster (nor a CRLF): where a caret the user places may
    /// rest. Stricter than `is_caret_boundary`, which edits from elsewhere
    /// are checked against.
    pub fn is_grapheme_boundary(&self, offset: usize) -> bool {
        if !self.is_caret_boundary(offset) {
            return false;
        }
        let len = self.rope.len_bytes();
        if offset == 0 || offset == len {
            return true;
        }
        let mut cursor = GraphemeCursor::new(offset, len, true);
        let (chunk, chunk_start, _, _) = self.rope.chunk_at_byte(offset);
        loop {
            match cursor.is_boundary(chunk, chunk_start) {
                Ok(b) => return b,
                Err(GraphemeIncomplete::PreContext(n)) if n > 0 => {
                    let (c, s, _, _) = self.rope.chunk_at_byte(n - 1);
                    cursor.provide_context(c, s);
                }
                Err(_) => return true,
            }
        }
    }

    /// The start of the extended grapheme cluster holding `offset` (which
    /// may be past the end or inside a char): where a click or a vertical
    /// move that lands inside a cluster puts the caret.
    pub fn grapheme_floor(&self, offset: usize) -> usize {
        let o = self.caret_floor(offset);
        if self.is_grapheme_boundary(o) {
            o
        } else {
            self.prev_grapheme(o)
        }
    }

    /// The start of the char holding byte `offset`, clamped to the end.
    fn char_floor(&self, offset: usize) -> usize {
        let o = offset.min(self.rope.len_bytes());
        self.rope.char_to_byte(self.rope.byte_to_char(o))
    }

    /// Character column of `offset` within its line.
    pub fn column_of(&self, offset: usize) -> usize {
        let line = self.line_of(offset);
        self.rope.byte_to_char(offset) - self.rope.byte_to_char(self.line_start(line))
    }

    /// UTF-16 code-unit offset of a byte offset (platform text-input APIs
    /// count in UTF-16). Clamped to the document.
    pub fn byte_to_utf16(&self, offset: usize) -> usize {
        let c = self.rope.byte_to_char(offset.min(self.rope.len_bytes()));
        self.rope.char_to_utf16_cu(c)
    }

    /// Byte offset of a UTF-16 offset, clamped to the document. An offset
    /// inside a surrogate pair rounds down to the start of its char.
    pub fn utf16_to_byte(&self, utf16: usize) -> usize {
        let u = utf16.min(self.rope.len_utf16_cu());
        self.rope.char_to_byte(self.rope.utf16_cu_to_char(u))
    }

    /// Byte offset of a UTF-16 offset that must name a caret position:
    /// `None` if it is past the end, inside a surrogate pair, or between
    /// the `\r` and `\n` of a CRLF.
    pub fn utf16_to_byte_exact(&self, utf16: usize) -> Option<usize> {
        if utf16 > self.rope.len_utf16_cu() {
            return None;
        }
        let c = self.rope.utf16_cu_to_char(utf16);
        if self.rope.char_to_utf16_cu(c) != utf16 {
            return None;
        }
        let b = self.rope.char_to_byte(c);
        self.is_caret_boundary(b).then_some(b)
    }

    /// True if a caret may sit at byte `offset`: in bounds, on a char
    /// boundary, and not between the `\r` and `\n` of a CRLF.
    pub fn is_caret_boundary(&self, offset: usize) -> bool {
        if self.check_range(&(offset..offset)).is_err() {
            return false;
        }
        let c = self.rope.byte_to_char(offset);
        !(c > 0
            && c < self.rope.len_chars()
            && self.rope.char(c - 1) == '\r'
            && self.rope.char(c) == '\n')
    }

    /// Where moving right by a word (Ctrl+Right, Alt+Right on macOS) takes
    /// a caret at `offset`: past any whitespace, then to the end of the
    /// run that follows (word characters, or other non-space characters,
    /// as in `word_at`). A line break is a stop of its own: from the end
    /// of a line, the move goes to the start of the next one. An offset
    /// past the end or off a char boundary is first moved down onto one.
    pub fn next_word_end(&self, offset: usize) -> usize {
        let (line, at, text) = self.line_and_column(offset);
        let start = self.line_start(line);
        if at >= text.len() {
            return if line + 1 < self.len_lines() {
                self.line_start(line + 1)
            } else {
                self.rope.len_bytes()
            };
        }
        start + next_word_end_in(&text, at)
    }

    /// Where moving left by a word (Ctrl+Left, Alt+Left on macOS) takes a
    /// caret at `offset`: back over any whitespace, then to the start of
    /// the run before it. From the start of a line, the move goes to the
    /// end of the line before (a CRLF is one step).
    pub fn prev_word_start(&self, offset: usize) -> usize {
        let (line, at, text) = self.line_and_column(offset);
        let start = self.line_start(line);
        if at == 0 {
            return self.prev_char(start);
        }
        start + prev_word_start_in(&text, at)
    }

    /// The line holding `offset` (clamped to the document), the offset's
    /// column in bytes, moved down onto a char boundary and no further than
    /// the line's end, and the line's text without its terminator.
    fn line_and_column(&self, offset: usize) -> (usize, usize, String) {
        let line = self.line_of(offset.min(self.rope.len_bytes()));
        let text = self.line_text(line);
        let mut at = offset.saturating_sub(self.line_start(line)).min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        (line, at, text)
    }

    /// The word around `offset`, for double-click selection: a run of word
    /// characters (alphanumeric or `_`), a run of other non-space characters,
    /// or a run of whitespace. Never crosses a line break. An offset at the
    /// end of a line selects the run before it.
    pub fn word_at(&self, offset: usize) -> Range<usize> {
        let line = self.line_of(offset.min(self.rope.len_bytes()));
        let start = self.line_start(line);
        let text = self.line_text(line);
        let mut at = offset.saturating_sub(start).min(text.len());
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        // Inside a cluster (between a letter and its accent): its start.
        let mut cursor = GraphemeCursor::new(at, text.len(), true);
        if cursor.is_boundary(&text, 0) == Ok(false) {
            at = cursor.prev_boundary(&text, 0).ok().flatten().unwrap_or(0);
        }
        // The cluster the offset sits on, or the one before it at line end.
        let pivot = text
            .get(at..)
            .and_then(|t| t.graphemes(true).next())
            .or_else(|| text.get(..at).and_then(|t| t.graphemes(true).next_back()));
        let Some(pivot) = pivot else {
            return start + at..start + at;
        };
        let k = grapheme_class(pivot);
        let before = text.get(..at).unwrap_or("");
        let after = text.get(at..).unwrap_or("");
        let left: usize = before
            .graphemes(true)
            .rev()
            .take_while(|&g| grapheme_class(g) == k)
            .map(str::len)
            .sum();
        let right: usize = after
            .graphemes(true)
            .take_while(|&g| grapheme_class(g) == k)
            .map(str::len)
            .sum();
        start + at - left..start + at + right
    }

    /// The whole of `offset`'s line including its terminator, for
    /// triple-click selection.
    pub fn line_range(&self, offset: usize) -> Range<usize> {
        let line = self.line_of(offset.min(self.rope.len_bytes()));
        let end = if line + 1 < self.len_lines() {
            self.line_start(line + 1)
        } else {
            self.rope.len_bytes()
        };
        self.line_start(line)..end
    }
}

/// Split a file's bytes into its BOM flag and text, refusing anything that
/// is not UTF-8 text. A NUL is never in text, but fills UTF-16 without a
/// BOM, which is otherwise valid UTF-8 when it is ASCII: editing and saving
/// that as UTF-8 would corrupt it.
fn split_bom(bytes: &[u8]) -> Result<(bool, &str), OpenError> {
    if bytes.starts_with(b"\xFF\xFE") || bytes.starts_with(b"\xFE\xFF") || bytes.contains(&0) {
        return Err(OpenError::NotUtf8);
    }
    let (bom, body) = match bytes.strip_prefix(BOM) {
        Some(rest) => (true, rest),
        None => (false, bytes),
    };
    let text = std::str::from_utf8(body).map_err(|_| OpenError::NotUtf8)?;
    Ok((bom, text))
}

/// True if byte `i` of `s` falls between the `\r` and `\n` of a CRLF.
fn splits_crlf(s: &[u8], i: usize) -> bool {
    i > 0 && s.get(i - 1) == Some(&b'\r') && s.get(i) == Some(&b'\n')
}

impl Default for Buffer {
    fn default() -> Self {
        Self::new()
    }
}

/// Within one line's text `line` (no line break), where moving right by
/// a word from byte `at` goes: past any whitespace, then to the end of the
/// run that follows, as `Buffer::next_word_end` does. Live Preview runs it
/// on the text as drawn. `at` past the end gives the end; off a char
/// boundary, `at` unchanged. From inside a cluster (between a letter and
/// its accent), the move starts from the cluster's start, so the accent
/// is not a run of its own.
pub fn next_word_end_in(line: &str, at: usize) -> usize {
    if line.get(at..).is_none() {
        return at.min(line.len());
    }
    let mut cursor = GraphemeCursor::new(at, line.len(), true);
    let from = if cursor.is_boundary(line, 0) == Ok(false) {
        cursor.prev_boundary(line, 0).ok().flatten().unwrap_or(0)
    } else {
        at
    };
    let Some(rest) = line.get(from..) else {
        return at;
    };
    let at = from;
    let mut graphemes = rest.graphemes(true).peekable();
    let mut moved = 0;
    while let Some(g) = graphemes.next_if(|&g| grapheme_class(g) == 1) {
        moved += g.len();
    }
    if let Some(&first) = graphemes.peek() {
        let k = grapheme_class(first);
        while let Some(g) = graphemes.next_if(|&g| grapheme_class(g) == k) {
            moved += g.len();
        }
    }
    at + moved
}

/// Within one line's text `line` (no line break), where moving left by a
/// word from byte `at` goes: back over any whitespace, then to the start
/// of the run before it, as `Buffer::prev_word_start` does. `at` past the
/// end or off a char boundary is returned unchanged.
pub fn prev_word_start_in(line: &str, at: usize) -> usize {
    let Some(before) = line.get(..at) else {
        return at;
    };
    let mut graphemes = before.graphemes(true).rev().peekable();
    let mut moved = 0;
    while let Some(g) = graphemes.next_if(|&g| grapheme_class(g) == 1) {
        moved += g.len();
    }
    if let Some(&last) = graphemes.peek() {
        let k = grapheme_class(last);
        while let Some(g) = graphemes.next_if(|&g| grapheme_class(g) == k) {
            moved += g.len();
        }
    }
    at - moved
}

/// A char's kind for word movement and selection: a word character
/// (alphanumeric or `_`), whitespace, or anything else (punctuation).
fn word_class(c: char) -> u8 {
    if c.is_alphanumeric() || c == '_' {
        0
    } else if c.is_whitespace() {
        1
    } else {
        2
    }
}

/// An extended grapheme cluster's kind, as `word_class`, by its first
/// char: a letter's combining marks stay in its word.
fn grapheme_class(g: &str) -> u8 {
    g.chars().next().map_or(1, word_class)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_pair_is_found_also_across_chunks() {
        let mut text = String::new();
        for i in 0..4000 {
            text.push_str(["]:", "]", ":", "é]]:", "x"][i * 7 % 5]);
        }
        let mut b = Buffer::open(text.as_bytes()).unwrap();
        for at in (0..text.len()).step_by(97) {
            if b.is_caret_boundary(at) {
                b.replace(at..at, "]").unwrap();
            }
        }
        let text = b.text();
        assert!(b.rope.chunks().count() > 4);
        let found: Vec<usize> = b.positions_of(*b"]:").collect();
        let all: Vec<usize> = text.match_indices("]:").map(|(i, _)| i).collect();
        assert_eq!(found, all);
    }

    #[test]
    fn a_snapshot_keeps_the_text_it_was_taken_with() {
        let mut b = Buffer::open("\u{FEFF}one\r\n".as_bytes()).unwrap();
        let s = b.snapshot();
        b.replace(0..3, "two").unwrap();
        assert_eq!(s.text(), "one\r\n", "after the BOM, as text() gives");
        assert_eq!(b.snapshot().text(), b.text());
    }

    #[test]
    fn bytes_from_reads_in_place_to_the_end() {
        let b = Buffer::open("a\u{e9}b\n![x](y)".as_bytes()).unwrap();
        let at = |o: usize| b.bytes_from(o).collect::<Vec<u8>>();
        assert_eq!(at(5), b"![x](y)");
        // Inside a character, and past the end.
        assert_eq!(at(2), &"\u{e9}b\n![x](y)".as_bytes()[1..]);
        assert!(at(100).is_empty());
    }

    #[test]
    fn offsets_follow_edits_undo_and_reload() {
        let mut b = Buffer::open(b"one two three").unwrap();
        let r0 = b.revision();
        // Before, inside and after a replaced word.
        let mut o = [2, 5, 9, 13];
        b.replace(4..7, "TWENTY").unwrap();
        assert!(b.map_offsets(r0, &mut o));
        assert_eq!(o, [2, 4, 12, 16]);
        let r1 = b.revision();
        b.commit_group();
        b.undo().unwrap();
        let mut o = [7, 12];
        assert!(b.map_offsets(r1, &mut o));
        assert_eq!(o, [4, 9], "inside the undone text: its start");
        let r2 = b.revision();
        b.reload(b"one two three!").unwrap();
        let mut o = [12, 13];
        assert!(b.map_offsets(r2, &mut o));
        assert_eq!(o, [12, 14], "text inserted at an offset goes before it");
        // Nothing changed: nothing moves.
        let mut o = [3];
        assert!(b.map_offsets(b.revision(), &mut o));
        assert_eq!(o, [3]);
    }

    #[test]
    fn offsets_can_stay_before_text_inserted_at_them() {
        let mut b = Buffer::open(b"one\ntwo\n").unwrap();
        let r0 = b.revision();
        b.replace(0..0, "new\n").unwrap();
        b.replace(8..8, "!").unwrap();
        let mut o = [0, 4, 8];
        assert!(b.map_offsets_before(r0, &mut o));
        assert_eq!(o, [0, 8, 13], "text inserted at an offset goes after it");
        let mut o = [0, 4];
        assert!(b.map_offsets(r0, &mut o));
        assert_eq!(o, [4, 9]);
        // A replacement starting at the offset still moves nothing past it.
        let r1 = b.revision();
        b.replace(0..3, "NEW!").unwrap();
        let mut o = [0, 3];
        assert!(b.map_offsets_before(r1, &mut o));
        assert_eq!(o, [0, 4]);
    }

    #[test]
    fn offsets_from_too_long_ago_are_clamped_onto_carets() {
        let mut b = Buffer::open("a\r\nb".as_bytes()).unwrap();
        let r0 = b.revision();
        for _ in 0..CHANGE_LOG + 1 {
            b.replace(0..0, "x").unwrap();
            b.replace(0..1, "").unwrap();
        }
        let mut o = [2, 99];
        assert!(!b.map_offsets(r0, &mut o), "the log no longer reaches back");
        assert_eq!(o, [1, 4], "off the CRLF's middle, and into the text");
        // Another Buffer's revision is not known either.
        let mut o = [0];
        assert!(!b.map_offsets(Buffer::new().revision(), &mut o));
    }

    #[test]
    fn another_buffers_revision_between_ours_is_not_known() {
        let mut b = Buffer::open(b"abc").unwrap();
        let r0 = b.revision();
        // Another Buffer takes a revision from the shared counter between
        // two of this Buffer's own.
        let mut other = Buffer::open(b"xyz").unwrap();
        other.replace(0..1, "q").unwrap();
        let foreign = other.revision();
        b.replace(0..0, "12345").unwrap();
        assert!(r0 < foreign && foreign < b.revision());
        let mut o = [1];
        assert!(
            !b.map_offsets(foreign, &mut o),
            "not this Buffer's revision"
        );
        assert_eq!(o, [1], "only clamped, not moved by changes");
        let mut o = [1];
        assert!(b.map_offsets(r0, &mut o));
        assert_eq!(o, [6]);
    }

    #[test]
    fn edits_since_lists_each_replaced_span_in_order() {
        let mut b = Buffer::open(b"abcdef").unwrap();
        let r0 = b.revision();
        b.replace_all(&[(1..2, "XY"), (4..6, "")]).unwrap();
        b.replace(0..0, ">").unwrap();
        let e: Vec<_> = b.edits_since(r0).unwrap().collect();
        // replace_all goes right to left.
        assert_eq!(e, vec![(4, 2, 0), (1, 1, 2), (0, 0, 1)]);
        assert_eq!(b.edit_count_since(r0), Some(3));
        assert_eq!(b.edit_count_since(b.revision()), Some(0));
        assert!(b.edits_since(Buffer::new().revision()).is_none());
    }

    #[test]
    fn huge_offsets_do_not_overflow() {
        let mut b = Buffer::open(b"abc").unwrap();
        let r0 = b.revision();
        b.replace(0..0, "xy").unwrap();
        let mut o = [usize::MAX];
        assert!(b.map_offsets(r0, &mut o));
        assert_eq!(o, [5]);
    }

    #[test]
    fn caret_floor_steps_back_onto_a_caret() {
        let b = Buffer::open("\u{e9}\r\n".as_bytes()).unwrap();
        assert_eq!(b.caret_floor(1), 0, "inside a character");
        assert_eq!(b.caret_floor(3), 2, "between CR and LF");
        assert_eq!(b.caret_floor(4), 4);
        assert_eq!(b.caret_floor(40), 4);
    }

    #[test]
    fn revision_changes_with_every_text_change_and_never_repeats() {
        let mut b = Buffer::open(b"one\ntwo\n").unwrap();
        let mut seen = vec![b.revision()];
        let mut step = |b: &Buffer| {
            assert!(!seen.contains(&b.revision()), "revision reused");
            seen.push(b.revision());
        };
        b.replace(0..3, "ONE").unwrap();
        step(&b);
        b.commit_group();
        b.undo().unwrap();
        step(&b); // the same text as at open, but a new revision
        b.redo().unwrap();
        step(&b);
        b.reload(b"three\n").unwrap();
        step(&b);
        // A fresh Buffer never shares a revision with an older one.
        step(&Buffer::open(b"three\n").unwrap());
        // Reads and a no-op reload leave it alone.
        let r = b.revision();
        let _ = (b.text(), b.slice(0..1), b.is_dirty());
        b.reload(b"three\n").unwrap();
        assert_eq!(b.revision(), r);
    }

    /// Runs `f` with `splice_all`'s one-pass threshold at `from`.
    fn batching<T>(from: usize, f: impl FnOnce() -> T) -> T {
        let was = BATCH_FROM.with(|b| b.replace(from));
        let out = f();
        BATCH_FROM.with(|b| b.set(was));
        out
    }

    /// One typing step: where, how many bytes it removes, what it types.
    type Typed = (usize, usize, String);

    /// A Buffer after one step: its text, where every offset before the
    /// step landed, and the step's edits.
    type Step = (String, Vec<usize>, Vec<(usize, usize, usize)>);

    /// What a Buffer went through, to compare two: its text after each
    /// step, and where some offsets landed across each step.
    fn history(text: &str, edits: &[(Range<usize>, String)], typed: &[Typed]) -> Vec<Step> {
        let mut b = Buffer::open(text.as_bytes()).unwrap();
        let mut out = vec![];
        let probe: Vec<usize> = (0..=b.len_bytes()).collect();
        let mut step = |b: &mut Buffer, f: &mut dyn FnMut(&mut Buffer)| {
            let r = b.revision();
            f(b);
            let mut o = probe.clone();
            assert!(b.map_offsets(r, &mut o));
            let edits = b.edits_since(r).map(|e| e.collect()).unwrap_or_default();
            out.push((b.text(), o, edits));
        };
        let refs: Vec<(Range<usize>, &str)> =
            edits.iter().map(|(r, w)| (r.clone(), w.as_str())).collect();
        step(&mut b, &mut |b| {
            b.replace_all(&refs).unwrap();
        });
        // A typing group: typing, overtyping and deleting, forward and
        // back, its own text too.
        step(&mut b, &mut |b| {
            for (at, removed, t) in typed {
                let at = (*at).min(b.len_bytes());
                let end = (at + removed).min(b.len_bytes());
                if b.replace(at..end, t).is_err() {
                    break;
                }
            }
            b.commit_group();
        });
        for _ in 0..2 {
            step(&mut b, &mut |b| {
                b.undo();
            });
        }
        for _ in 0..2 {
            step(&mut b, &mut |b| {
                b.redo();
            });
        }
        out
    }

    /// Checked against one copy of the text, many ranges are still refused
    /// off a char boundary or past the end, changing nothing.
    #[test]
    fn many_edits_are_checked_as_few_are() {
        for from in [0, usize::MAX] {
            batching(from, || {
                let mut b = Buffer::open("aé b".as_bytes()).unwrap();
                let r0 = b.revision();
                for bad in [2..3, 0..9, Range { start: 3, end: 2 }] {
                    assert_eq!(b.replace_all(&[(0..1, "x"), (bad, "y")]), Err(RangeError));
                }
                assert_eq!((b.text().as_str(), b.revision()), ("aé b", r0));
                b.replace_all(&[(0..1, "x"), (1..3, "e")]).unwrap();
                assert_eq!(b.text(), "xe b");
            });
        }
    }

    proptest! {
        #[test]
        fn open_save_is_identity(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
            if let Ok(b) = Buffer::open(&bytes) {
                prop_assert_eq!(b.save_bytes(), bytes);
            }
        }

        /// Replace All, Undo and Redo made in one pass give the same text,
        /// change log and undo history as made a splice at a time.
        #[test]
        fn one_pass_splices_are_the_same_as_one_at_a_time(
            text in "(é|a|b|\r\n|\n|\r)*",
            picks in proptest::collection::vec(
                (any::<prop::sample::Index>(), 0..3usize, "(é|x|\r\n|)"),
                0..10,
            ),
            typed in proptest::collection::vec(
                (0..4usize, 0..3usize, "(é|t|\n|)", any::<bool>()),
                0..8,
            ),
        ) {
            let b = Buffer::open(text.as_bytes()).unwrap();
            let text = b.text();
            // Sorted, disjoint ranges on char boundaries.
            let bounds: Vec<usize> = (0..=text.len()).filter(|&o| text.is_char_boundary(o)).collect();
            let mut starts: Vec<(usize, usize, String)> = picks
                .into_iter()
                .map(|(i, n, w)| {
                    let k = i.index(bounds.len());
                    (k, (k + n).min(bounds.len() - 1), w)
                })
                .collect();
            starts.sort_by_key(|p| p.0);
            let mut edits = vec![];
            let mut end = 0;
            for (k, e, w) in starts {
                let (a, z) = (bounds[k], bounds[e]);
                if a < end || (a == end && !edits.is_empty() && a == z) {
                    continue;
                }
                edits.push((a..z, w));
                end = z;
            }
            // Typing moves on past what it types; Backspace moves back
            // over what it deletes; either may delete what was typed.
            let mut at: usize = 0;
            let typed: Vec<Typed> = typed
                .into_iter()
                .map(|(skip, removed, t, back)| {
                    at = if back {
                        at.saturating_sub(skip + removed)
                    } else {
                        at + skip % 2
                    };
                    let here = at;
                    at += t.len();
                    (here, removed, t)
                })
                .collect();
            let one_pass = batching(0, || history(&text, &edits, &typed));
            let piecewise = batching(usize::MAX, || history(&text, &edits, &typed));
            prop_assert_eq!(one_pass, piecewise);
        }

        #[test]
        fn open_save_identity_text(s in "(\\PC|\r\n|\n|\r| )*", bom in any::<bool>()) {
            let mut bytes = if bom { BOM.to_vec() } else { vec![] };
            bytes.extend_from_slice(s.as_bytes());
            let b = Buffer::open(&bytes).unwrap();
            prop_assert_eq!(b.save_bytes(), bytes);
        }

        /// An offset kept across edits that never touch the character at
        /// it, with undo and redo among them, still points at it.
        #[test]
        fn mapped_offsets_stay_on_their_character(
            before in "(é|a|\r\n|\n)*",
            after in "(é|a|\r\n|\n)*",
            edits in proptest::collection::vec(
                (any::<bool>(), any::<prop::sample::Index>(), 0..4usize, "(é|b|\r\n)*", 0..3u8),
                0..12,
            ),
        ) {
            let mut b = Buffer::open(format!("{before}§{after}").as_bytes()).unwrap();
            let mut at = before.len();
            for (front, i, n, text, op) in edits {
                let rev = b.revision();
                // Another Buffer's revision, taken between two of this one's.
                let foreign = Buffer::new().revision();
                match op {
                    0 => { b.commit_group(); b.undo(); }
                    1 => { b.redo(); }
                    _ => {
                        // A char range wholly before or wholly after the marker.
                        let t = b.text();
                        let bounds: Vec<usize> = (0..=t.len())
                            .filter(|&o| t.is_char_boundary(o))
                            .filter(|&o| if front { o <= at } else { o > at })
                            .collect();
                        let s = bounds[i.index(bounds.len())];
                        let e = bounds.iter().copied().filter(|&o| o >= s).nth(n).unwrap_or(s);
                        b.replace(s..e, &text).unwrap();
                    }
                }
                prop_assert!(!b.map_offsets(foreign, &mut [0]));
                let mut o = [at];
                prop_assert!(b.map_offsets(rev, &mut o));
                at = o[0];
                prop_assert!(b.text().get(at..).is_some_and(|r| r.starts_with('§')));
            }
        }

        /// Whatever an operation did, the change it reports turns the text
        /// before into the text after.
        #[test]
        fn reported_changes_are_what_happened(
            src in "(é|a|\r\n|\n)*",
            ops in proptest::collection::vec(
                (0..7u8, any::<prop::sample::Index>(), 0..4usize, "(é|b|\r\n)*"),
                0..24,
            ),
        ) {
            let mut b = Buffer::open(src.as_bytes()).unwrap();
            for (op, i, n, text) in ops {
                let before = b.text();
                let bounds: Vec<usize> =
                    (0..=before.len()).filter(|&o| before.is_char_boundary(o)).collect();
                let k = i.index(bounds.len());
                let (s, e) = (bounds[k], bounds[(k + n).min(bounds.len() - 1)]);
                let back = |r: Option<Reverted>| r.map_or(TextChange::None, |r| r.change);
                let change = match op {
                    0 => back(b.undo()),
                    1 => back(b.redo()),
                    2 => back(b.cancel_open_group()),
                    3 => {
                        b.commit_group();
                        TextChange::None
                    }
                    4 if e < before.len() => b
                        .replace_all(&[(s..e, &text), (before.len()..before.len(), "z")])
                        .unwrap(),
                    _ => TextChange::Span(b.replace(s..e, &text).unwrap()),
                };
                let after = b.text();
                match change {
                    TextChange::None => prop_assert_eq!(before, after),
                    TextChange::Span(r) => {
                        let mut t = after.clone();
                        t.replace_range(r.start..r.start + r.inserted_len, &r.removed);
                        prop_assert_eq!(t, before);
                    }
                    TextChange::Wide => prop_assert!(false, "a short text"),
                }
            }
        }

        /// A reload yields the disk bytes exactly, clean; undo gives back the
        /// previous bytes (Dirty) and redo the disk bytes again (clean).
        #[test]
        fn reload_round_trips_through_undo(
            old in "(é|a|b|\r\n|\n| )*",
            new in "(é|a|b|\r\n|\n| )*",
            old_bom in any::<bool>(),
            new_bom in any::<bool>(),
        ) {
            let with_bom = |bom: bool, s: &str| {
                let mut v = if bom { BOM.to_vec() } else { vec![] };
                v.extend_from_slice(s.as_bytes());
                v
            };
            let (old, new) = (with_bom(old_bom, &old), with_bom(new_bom, &new));
            let mut b = Buffer::open(&old).unwrap();
            b.replace(0..0, "x").unwrap();
            let edited = b.save_bytes();
            let r = b.reload(&new).unwrap();
            prop_assert_eq!(b.save_bytes(), new.clone());
            prop_assert!(!b.is_dirty());
            if let TextChange::Span(r) = r {
                // The reported edit turns the edited text into the new text.
                let mut t = b.text();
                t.replace_range(r.start..r.start + r.inserted_len, &r.removed);
                prop_assert_eq!(with_bom(edited.starts_with(BOM), &t), edited.clone());
            }
            if edited != new {
                let c = b.undo().unwrap().caret;
                prop_assert!(b.is_caret_boundary(c), "undo caret {}", c);
                prop_assert_eq!(b.save_bytes(), edited);
                prop_assert!(b.is_dirty());
                let c = b.redo().unwrap().caret;
                prop_assert!(b.is_caret_boundary(c), "redo caret {}", c);
                prop_assert_eq!(b.save_bytes(), new);
                prop_assert!(!b.is_dirty());
            }
        }
    }

    #[test]
    fn reload_replaces_only_the_changed_span() {
        let mut b = Buffer::open("one\r\ntwo é\r\nthree".as_bytes()).unwrap();
        let r = b.reload("one\r\ntwo è\r\nthree".as_bytes()).unwrap();
        assert_eq!(
            r,
            TextChange::Span(Replaced {
                start: 9,
                removed: "é".into(),
                inserted_len: 2
            })
        );
        assert_eq!(
            b.reload("one\r\ntwo è\r\nthree".as_bytes()).unwrap(),
            TextChange::None
        );
        assert_eq!(b.undo().unwrap().caret, 11);
        assert_eq!(b.text(), "one\r\ntwo é\r\nthree");
    }

    /// Edits close together are one span, a run of typing included; ones
    /// far apart are not, or Undo of a Replace All of two words would copy
    /// and read all the text between them.
    #[test]
    fn only_edits_close_together_are_one_span() {
        let text = format!("a{}b", "-".repeat(SPREAD));
        let end = text.len();
        // In a long text, so that the span is not most of it.
        let mut b = Buffer::open(text.repeat(3).as_bytes()).unwrap();
        let far = b.replace_all(&[(0..1, "x"), (end - 1..end, "y")]).unwrap();
        // Two bytes removed, `SPREAD` left between them.
        assert!(matches!(far, TextChange::Span(_)));
        let far = b.replace_all(&[(0..0, "x"), (end..end, "y")]).unwrap();
        assert_eq!(far, TextChange::Wide);
        assert_eq!(b.undo().unwrap().change, TextChange::Wide);
        for (i, c) in ["o", "n", "e"].into_iter().enumerate() {
            b.replace(i..i, c).unwrap();
        }
        assert_eq!(
            b.undo().unwrap().change,
            TextChange::Span(Replaced {
                start: 0,
                removed: "one".into(),
                inserted_len: 0
            })
        );
    }

    /// Undo and redo of an edit to most of a long text copy none of it to
    /// report it.
    #[test]
    fn an_edit_to_most_of_a_long_text_is_wide() {
        let long = "x\n".repeat(SPREAD);
        let mut b = Buffer::open(b"a\n").unwrap();
        b.replace(2..2, &long).unwrap();
        assert_eq!(b.undo().unwrap().change, TextChange::Wide);
        assert_eq!(b.redo().unwrap().change, TextChange::Wide);
        // Every line but its line break: little is untouched, yet it is
        // the whole text.
        let edits: Vec<_> = (0..SPREAD).map(|i| (2 * i + 2..2 * i + 3, "yz")).collect();
        assert_eq!(b.replace_all(&edits), Ok(TextChange::Wide));
    }

    #[test]
    fn carried_offsets_do_not_overflow() {
        let r = Replaced {
            start: 2,
            removed: "ab".into(),
            inserted_len: 5,
        };
        assert_eq!([0, 2, 3, 4, 9].map(|o| r.carry(o)), [0, 2, 7, 7, 12]);
        assert_eq!(r.carry(usize::MAX), usize::MAX);
    }

    #[test]
    fn reload_never_splits_a_crlf() {
        for (old, new) in [("a\r\n", "a\n"), ("a\n", "a\r\n"), ("a\r\nb", "a\r\r\nb")] {
            let mut b = Buffer::open(old.as_bytes()).unwrap();
            b.reload(new.as_bytes()).unwrap();
            let c = b.undo().unwrap().caret;
            assert!(b.is_caret_boundary(c), "{old:?} -> {new:?}: undo at {c}");
            let c = b.redo().unwrap().caret;
            assert!(b.is_caret_boundary(c), "{old:?} -> {new:?}: redo at {c}");
        }
    }

    /// E2E bug: UTF-16 without a BOM opened as editable UTF-8 (ASCII text
    /// interleaved with NULs) and saving corrupted it.
    #[test]
    fn utf16_without_a_bom_and_nuls_are_not_text() {
        let le = b"H\x00i\x00\n\x00";
        let be = b"\x00H\x00i\x00\n";
        for bytes in [&le[..], &be[..], b"a\x00b"] {
            assert_eq!(Buffer::open(bytes).err(), Some(OpenError::NotUtf8));
            let mut b = Buffer::open(b"abc").unwrap();
            assert_eq!(b.reload(bytes), Err(OpenError::NotUtf8));
            assert_eq!(b.text(), "abc");
        }
    }

    #[test]
    fn reload_refuses_non_utf8_and_keeps_the_buffer() {
        let mut b = Buffer::open(b"abc").unwrap();
        b.replace(0..0, "x").unwrap();
        assert_eq!(b.reload(b"\xFF\xFEa\x00"), Err(OpenError::NotUtf8));
        assert_eq!(b.text(), "xabc");
        assert!(b.is_dirty());
    }

    #[test]
    fn reload_restores_bom_and_line_ending_on_undo() {
        let mut b = Buffer::open(b"a\nb\n").unwrap();
        b.reload(b"\xEF\xBB\xBFa\r\nb\r\n").unwrap();
        assert!(b.has_bom());
        assert_eq!(b.line_ending(), LineEnding::CrLf);
        b.undo();
        assert!(!b.has_bom());
        assert_eq!(b.line_ending(), LineEnding::Lf);
        assert_eq!(b.save_bytes(), b"a\nb\n");
        // A BOM-only change is still an undo step.
        let mut b = Buffer::open(b"a").unwrap();
        b.reload(b"\xEF\xBB\xBFa").unwrap();
        assert!(b.undo().is_some());
        assert_eq!(b.save_bytes(), b"a");
    }

    #[test]
    fn undo_redo_groups() {
        let mut b = Buffer::open(b"hello").unwrap();
        b.replace(5..5, " a").unwrap();
        b.replace(7..7, "b").unwrap();
        b.commit_group();
        b.replace(0..1, "J").unwrap();
        b.commit_group();
        assert_eq!(b.text(), "Jello ab");
        assert_eq!(b.undo().unwrap().caret, 1);
        assert_eq!(b.text(), "hello ab");
        assert_eq!(b.undo().unwrap().caret, 5);
        assert_eq!(b.text(), "hello");
        assert_eq!(b.undo(), None);
        b.redo();
        b.redo();
        assert_eq!(b.text(), "Jello ab");
        b.undo();
        b.replace(0..0, "x").unwrap(); // new edit clears redo
        assert_eq!(b.redo(), None);
    }

    #[test]
    fn line_and_caret_helpers() {
        let b = Buffer::open("héllo\r\nab\n\nlast".as_bytes()).unwrap();
        assert_eq!(b.len_lines(), 4);
        assert_eq!(b.line_text(0), "héllo");
        assert_eq!(b.line_end(0), 6);
        assert_eq!(b.next_char(6), 8); // CRLF is one step
        assert_eq!(b.prev_char(8), 6);
        assert_eq!(b.column_of(3), 2);
        assert_eq!(b.next_char(b.len_bytes()), b.len_bytes());
    }

    #[test]
    fn replace_rejects_bad_ranges() {
        let mut b = Buffer::open("éab".as_bytes()).unwrap();
        assert_eq!(b.replace(1..2, "x"), Err(RangeError)); // inside 'é'
        assert_eq!(b.replace(0..9, "x"), Err(RangeError));
        #[allow(clippy::reversed_empty_ranges)]
        let inverted = 3..2;
        assert_eq!(b.replace(inverted, "x"), Err(RangeError));
        assert_eq!(b.text(), "éab");
        assert_eq!(b.slice(0..2).as_deref(), Some("é"));
        assert_eq!(b.slice(1..2), None);
    }

    #[test]
    fn dirty_tracks_saved_state_through_undo() {
        let mut b = Buffer::open(b"abc").unwrap();
        assert!(!b.is_dirty());
        b.replace(3..3, "d").unwrap();
        assert!(b.is_dirty());
        b.undo();
        assert!(!b.is_dirty());
        b.redo();
        b.mark_saved();
        assert!(!b.is_dirty());
        b.replace(0..0, "x").unwrap();
        assert!(b.is_dirty());
        b.undo();
        assert!(!b.is_dirty());
        b.undo();
        assert!(b.is_dirty());
        b.mark_unsaved();
        assert!(b.is_dirty());
    }

    #[test]
    fn undo_and_redo_never_put_the_caret_inside_a_crlf() {
        // Deleting the x joins `\r` and `\n` into a CRLF; the edit ends
        // between them.
        let mut b = Buffer::open(b"a\rx\nb").unwrap();
        b.replace_all(&[(2..3, "")]).unwrap();
        assert_eq!(b.text(), "a\r\nb");
        let c = b.undo().unwrap().caret;
        assert!(b.is_caret_boundary(c));
        let c = b.redo().unwrap().caret;
        assert!(b.is_caret_boundary(c), "{c}");
        assert_eq!(c, 1);
    }

    #[test]
    fn failed_redo_keeps_typing_group() {
        let mut b = Buffer::open(b"").unwrap();
        b.replace(0..0, "ab").unwrap();
        assert_eq!(b.redo(), None);
        b.replace(2..2, "c").unwrap();
        b.undo();
        assert_eq!(b.text(), "");
    }

    #[test]
    fn utf16_offsets_round_trip() {
        let b = Buffer::open("a😀é\r\nb".as_bytes()).unwrap();
        // a=1 byte/1 cu, 😀=4 bytes/2 cu, é=2 bytes/1 cu
        assert_eq!(b.byte_to_utf16(1), 1);
        assert_eq!(b.byte_to_utf16(5), 3);
        assert_eq!(b.byte_to_utf16(7), 4);
        assert_eq!(b.utf16_to_byte(3), 5);
        assert_eq!(b.utf16_to_byte(2), 1); // inside the pair rounds down
        assert_eq!(b.utf16_to_byte(99), b.len_bytes());
        assert_eq!(b.byte_to_utf16(99), b.byte_to_utf16(b.len_bytes()));
    }

    #[test]
    fn exact_utf16_rejects_split_positions() {
        let b = Buffer::open("a😀\r\nb".as_bytes()).unwrap();
        assert_eq!(b.utf16_to_byte_exact(1), Some(1));
        assert_eq!(b.utf16_to_byte_exact(2), None); // inside the pair
        assert_eq!(b.utf16_to_byte_exact(3), Some(5));
        assert_eq!(b.utf16_to_byte_exact(4), None); // inside CRLF
        assert_eq!(b.utf16_to_byte_exact(6), Some(8));
        assert_eq!(b.utf16_to_byte_exact(7), None); // past the end
        assert!(!b.is_caret_boundary(2));
        assert!(!b.is_caret_boundary(99));
    }

    #[test]
    fn cancel_open_group_restores_clean_state() {
        let mut b = Buffer::open(b"hello").unwrap();
        b.replace(5..5, "k").unwrap();
        b.replace(5..6, "ka").unwrap();
        assert!(b.is_dirty());
        assert_eq!(
            b.cancel_open_group(),
            Some(Reverted {
                caret: 5,
                change: TextChange::Span(Replaced {
                    start: 5,
                    removed: "ka".into(),
                    inserted_len: 0
                })
            })
        );
        assert_eq!(b.text(), "hello");
        assert!(!b.is_dirty());
        assert_eq!(b.undo(), None);
        assert_eq!(b.cancel_open_group(), None);
    }

    /// The word moves within a line's text, as Live Preview runs them on
    /// the text as drawn; out-of-range offsets never panic.
    #[test]
    fn word_moves_within_a_line() {
        let l = "ab, cd  é";
        assert_eq!(next_word_end_in(l, 0), 2);
        assert_eq!(next_word_end_in(l, 2), 3); // punctuation is a run
        assert_eq!(next_word_end_in(l, 3), 6);
        assert_eq!(next_word_end_in(l, 6), l.len());
        assert_eq!(next_word_end_in(l, 99), l.len());
        assert_eq!(prev_word_start_in(l, l.len()), 8);
        assert_eq!(prev_word_start_in(l, 8), 4);
        assert_eq!(prev_word_start_in(l, 3), 2);
        assert_eq!(prev_word_start_in(l, 0), 0);
        assert_eq!(prev_word_start_in(l, 99), 99);
        assert_eq!(prev_word_start_in(l, 9), 9, "inside 'é'");
    }

    #[test]
    fn word_and_line_ranges() {
        let b = Buffer::open("foo_bar  +=x\r\nnext\n".as_bytes()).unwrap();
        assert_eq!(b.word_at(0), 0..7);
        assert_eq!(b.word_at(4), 0..7);
        assert_eq!(b.word_at(7), 7..9); // whitespace run
        assert_eq!(b.word_at(9), 9..11); // punctuation run
        assert_eq!(b.word_at(12), 11..12); // line end: the word before
        assert_eq!(b.word_at(14), 14..18);
        assert_eq!(b.word_at(b.len_bytes()), b.len_bytes()..b.len_bytes());
        let u = Buffer::open("héllo wörld".as_bytes()).unwrap();
        assert_eq!(u.word_at(8), 7..13);
        assert_eq!(u.word_at(2), 0..6); // inside 'é' snaps to the char
        assert_eq!(Buffer::new().word_at(5), 0..0);
        assert_eq!(b.word_at(99), b.len_bytes()..b.len_bytes());
        let crlf = Buffer::open(b"\r\n").unwrap();
        assert_eq!(crlf.word_at(1), 0..0);
        assert_eq!(b.line_range(3), 0..14);
        assert_eq!(b.line_range(15), 14..19);
        assert_eq!(b.line_range(b.len_bytes()), 19..19);
    }

    #[test]
    fn word_movement_right() {
        let b = Buffer::open("foo_bar  +=x, y\r\n\r\nnext\n".as_bytes()).unwrap();
        // Over a word, then whitespace and a punctuation run, then a word.
        assert_eq!(b.next_word_end(0), 7);
        assert_eq!(b.next_word_end(3), 7);
        assert_eq!(b.next_word_end(7), 11);
        assert_eq!(b.next_word_end(11), 12);
        assert_eq!(b.next_word_end(12), 13); // the comma
        assert_eq!(b.next_word_end(13), 15); // " y": space, then the word
                                             // A line break is its own stop; a CRLF is crossed as one.
        assert_eq!(b.next_word_end(15), 17);
        assert_eq!(b.next_word_end(17), 19); // an empty line
        assert_eq!(b.next_word_end(19), 23);
        assert_eq!(b.next_word_end(23), 24);
        assert_eq!(b.next_word_end(24), 24); // the end stays put
        assert_eq!(b.next_word_end(99), 24);
        // Trailing whitespace stops at the line's end.
        let t = Buffer::open("ab   \ncd".as_bytes()).unwrap();
        assert_eq!(t.next_word_end(2), 5);
        assert_eq!(t.next_word_end(5), 6);
        // Multibyte: whole chars, and an offset inside one snaps down.
        let u = Buffer::open("héllo wörld — ok".as_bytes()).unwrap();
        assert_eq!(u.next_word_end(0), 6);
        assert_eq!(u.next_word_end(2), 6);
        assert_eq!(u.next_word_end(6), 13);
        assert_eq!(u.next_word_end(13), 17); // the em dash, three bytes
        assert_eq!(u.next_word_end(17), 20);
        let cjk = Buffer::open("日本語 テスト".as_bytes()).unwrap();
        assert_eq!(cjk.next_word_end(0), 9);
        assert_eq!(cjk.next_word_end(9), 19);
        assert_eq!(Buffer::new().next_word_end(0), 0);
    }

    #[test]
    fn word_movement_left() {
        let b = Buffer::open("foo_bar  +=x, y\r\n\r\nnext\n".as_bytes()).unwrap();
        assert_eq!(b.prev_word_start(24), 23); // the empty last line
        assert_eq!(b.prev_word_start(23), 19);
        assert_eq!(b.prev_word_start(21), 19);
        assert_eq!(b.prev_word_start(19), 17); // over the CRLF as one
        assert_eq!(b.prev_word_start(17), 15);
        assert_eq!(b.prev_word_start(15), 14);
        assert_eq!(b.prev_word_start(14), 12); // ", " then the comma
        assert_eq!(b.prev_word_start(12), 11);
        assert_eq!(b.prev_word_start(11), 9); // "+=" after the spaces
        assert_eq!(b.prev_word_start(9), 0);
        assert_eq!(b.prev_word_start(5), 0);
        assert_eq!(b.prev_word_start(0), 0);
        // Leading whitespace stops at the line's start.
        let t = Buffer::open("ab\n   cd".as_bytes()).unwrap();
        assert_eq!(t.prev_word_start(6), 3);
        assert_eq!(t.prev_word_start(3), 2);
        let u = Buffer::open("héllo wörld — ok".as_bytes()).unwrap();
        assert_eq!(u.prev_word_start(20), 18);
        assert_eq!(u.prev_word_start(18), 14);
        assert_eq!(u.prev_word_start(14), 7);
        assert_eq!(u.prev_word_start(9), 7); // inside 'ö' snaps down first
        assert_eq!(u.prev_word_start(7), 0);
        assert_eq!(Buffer::new().prev_word_start(3), 0);
    }

    /// Caret steps and Backspace/Delete take a whole extended grapheme
    /// cluster: an emoji with a skin tone, a flag, a ZWJ family, a letter
    /// with a combining accent, a CRLF.
    #[test]
    fn caret_steps_take_whole_grapheme_clusters() {
        let text = "A \u{1F44B}\u{1F3FD} \u{1F1E6}\u{1F1FA}";
        let b = Buffer::open(text.as_bytes()).unwrap();
        let stops = [0, 1, 2, 10, 11, 19];
        for w in stops.windows(2) {
            assert_eq!(b.next_grapheme(w[0]), w[1], "right from {}", w[0]);
            assert_eq!(b.prev_grapheme(w[1]), w[0], "left from {}", w[1]);
        }
        assert_eq!(b.next_grapheme(19), 19);
        assert_eq!(b.prev_grapheme(0), 0);
        // Between the two regional indicators, or the hand and its tone.
        assert!(!b.is_grapheme_boundary(15));
        assert!(!b.is_grapheme_boundary(6));
        assert!(b.is_caret_boundary(15), "still a char boundary for edits");
        assert_eq!(b.grapheme_floor(15), 11);
        assert_eq!(b.grapheme_floor(16), 11, "inside a char too");
        assert_eq!(b.grapheme_floor(99), 19);

        let family = "x\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}y";
        let f = Buffer::open(family.as_bytes()).unwrap();
        let end = family.len() - 1;
        assert_eq!(f.next_grapheme(1), end);
        assert_eq!(f.prev_grapheme(end), 1);
        for o in 2..end {
            assert_eq!(f.grapheme_floor(o), 1, "{o}");
        }

        let cafe = Buffer::open("cafe\u{301}!".as_bytes()).unwrap();
        assert_eq!(cafe.next_grapheme(3), 6);
        assert_eq!(cafe.prev_grapheme(6), 3);
        assert!(!cafe.is_grapheme_boundary(4));

        let crlf = Buffer::open("a\r\nb".as_bytes()).unwrap();
        assert_eq!(crlf.next_grapheme(1), 3);
        assert_eq!(crlf.prev_grapheme(3), 1);
        assert_eq!(crlf.grapheme_floor(2), 1);
    }

    /// Backspace from the end of `A 👋🏽 🇦🇺` deletes the flag whole, not
    /// one regional indicator of it.
    #[test]
    fn backspace_over_a_flag_deletes_it_whole() {
        let mut b = Buffer::open("A \u{1F44B}\u{1F3FD} \u{1F1E6}\u{1F1FA}".as_bytes()).unwrap();
        let end = b.len_bytes();
        let from = b.prev_grapheme(end);
        b.replace(from..end, "").unwrap();
        assert_eq!(b.text(), "A \u{1F44B}\u{1F3FD} ");
        let o = b.prev_grapheme(b.prev_grapheme(b.len_bytes()));
        assert_eq!(o, 2);
    }

    /// The steps agree with segmenting the whole text, in any chunking the
    /// rope picks: a long text crosses many chunks.
    #[test]
    fn grapheme_steps_match_whole_text_segmentation_across_chunks() {
        let unit = "ab\u{1F44B}\u{1F3FD} \u{1F1E6}\u{1F1FA}\u{1F1F3}\u{1F1FF}e\u{301}\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\r\n";
        let text = unit.repeat(400);
        let b = Buffer::open(text.as_bytes()).unwrap();
        let bounds: Vec<usize> = text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain([text.len()])
            .collect();
        for w in bounds.windows(2) {
            assert_eq!(b.next_grapheme(w[0]), w[1], "right from {}", w[0]);
            assert_eq!(b.prev_grapheme(w[1]), w[0], "left from {}", w[1]);
        }
        for o in (0..=text.len()).filter(|&o| text.is_char_boundary(o)) {
            assert_eq!(b.is_grapheme_boundary(o), bounds.contains(&o), "{o}");
        }
    }

    /// A word move or double-click keeps a letter's combining accent and a
    /// ZWJ emoji whole.
    #[test]
    fn words_keep_combining_marks_and_emoji_whole() {
        let line = "cafe\u{301} x";
        assert_eq!(next_word_end_in(line, 0), 6);
        assert_eq!(prev_word_start_in(line, 6), 0);
        let b = Buffer::open(line.as_bytes()).unwrap();
        assert_eq!(b.word_at(2), 0..6);
        assert_eq!(b.word_at(4), 0..6, "between the letter and its accent");
        let emoji = "\u{1F468}\u{200D}\u{1F469} a";
        assert_eq!(next_word_end_in(emoji, 0), 11);
        assert_eq!(prev_word_start_in(emoji, 11), 0);
    }

    /// Word-right from between a letter and its accent goes to the end of
    /// the word (bug: the orphaned accent was a punctuation run of its own,
    /// so the move stopped just past it, splitting the word).
    #[test]
    fn word_right_from_inside_a_cluster_takes_the_whole_word() {
        let line = "cafe\u{301}s x";
        assert_eq!(next_word_end_in(line, 4), 7);
        let b = Buffer::open(line.as_bytes()).unwrap();
        assert_eq!(b.next_word_end(4), 7);
        // A space with a mark on it is still whitespace to skip.
        assert_eq!(next_word_end_in(" \u{301}x", 1), 4);
    }

    #[test]
    fn word_moves_land_on_caret_boundaries() {
        let b = Buffer::open("a, é\r\n\r\n日本 x_y!\r\n".as_bytes()).unwrap();
        for o in 0..=b.len_bytes() {
            if !b.is_caret_boundary(o) {
                continue;
            }
            let r = b.next_word_end(o);
            let l = b.prev_word_start(o);
            assert!(
                b.is_caret_boundary(r) && r > o || r == b.len_bytes(),
                "{o} -> {r}"
            );
            assert!(b.is_caret_boundary(l) && l < o || o == 0, "{o} <- {l}");
        }
    }

    #[test]
    fn rejects_utf16_and_invalid() {
        assert!(Buffer::open(b"\xFF\xFEa\0").is_err());
        assert!(Buffer::open(b"\xC3\x28").is_err());
    }

    #[test]
    fn detects_line_endings() {
        assert_eq!(LineEnding::detect("a\r\nb\r\nc\n"), LineEnding::CrLf);
        assert_eq!(LineEnding::detect("a\nb\r\n"), LineEnding::Lf);
        assert_eq!(LineEnding::detect("abc"), LineEnding::Lf);
    }

    #[test]
    fn edit_preserves_untouched_text() {
        let src = b"\xEF\xBB\xBFone  \r\ntwo\r\nthree";
        let mut b = Buffer::open(src).unwrap();
        b.replace(7..7, "X").unwrap();
        assert_eq!(b.save_bytes(), b"\xEF\xBB\xBFone  \r\nXtwo\r\nthree");
    }
}
