//! Find and Replace in a Document (PRD 4.3): the Editor's side of a Pane's
//! Find Bar (`find_bar.rs`).
//!
//! Matches are byte ranges of the Document's raw Markdown, in every View
//! Mode (`markaround_search::find`). A view keeps the matches its Pane's
//! Find Bar last found (`FindMarks`), with the text revision they were
//! found in, and they are highlighted in its canvas: all of them dimly, the
//! current one strongly. The current match is the one the view's selection
//! is on: going to a match selects it, so in Live Preview its syntax shows
//! as it does at the caret, and closing the bar leaves it selected.
//!
//! Matches never go stale. An edit from any source (typing, Undo, an Agent
//! Edit, a reload) carries them through the Buffer's change log, dropping
//! any whose text it touched, until the bar's search runs again on the new
//! text; when the changes are unknown, or too many to follow, they are all
//! dropped. Replace checks its match against the text as it is now before
//! it changes anything, and Replace All finds every match again itself.
//!
//! Replace and Replace All change only the matched text (ADR-0002), as one
//! undo step each. A match in a table goes through a Cell Edit, which
//! rewrites only its row and keeps the table a table (escaping a `|` in the
//! new text, for one); one that crosses cells or the table's structure
//! (its pipes, a cell's padding, the delimiter row, an Overflow Cell, a
//! row's indent) is skipped and counted. Several matches in one row become
//! one row patch.

use crate::tables::TableModel;
use crate::Editor;
use markaround_search::find;
use markaround_search::fulltext::Query;
use std::borrow::Cow;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

/// The most range-by-edit steps carrying matches through the edits since
/// they were found may take; past it they are dropped until found again
/// (as `agent_edit`'s tints are).
const MAP_BUDGET: usize = 1 << 20;

/// A view's matches: sorted, disjoint, non-empty byte ranges of the text
/// at `revision`.
///
/// Past the cap (`more`), the matches after the last one kept are found in
/// the text as it is now, with `query`, only where they are wanted: the
/// lines painted, or the lines walked to the next or previous one.
#[derive(Debug, Clone)]
pub(crate) struct FindMarks {
    revision: u64,
    ranges: Arc<Vec<Range<usize>>>,
    /// There were more matches than these (the cap).
    more: bool,
    /// The query they were found with, for those past the cap.
    query: Option<Arc<Query>>,
}

impl FindMarks {
    pub(crate) fn new(
        revision: u64,
        ranges: Vec<Range<usize>>,
        more: bool,
        query: Option<Arc<Query>>,
    ) -> Self {
        Self {
            revision,
            ranges: Arc::new(ranges),
            more,
            query,
        }
    }

    /// The query, when there are matches past the ones kept.
    fn past_cap(&self) -> Option<Arc<Query>> {
        self.query.clone().filter(|_| self.more)
    }

    /// Carry the ranges through the Buffer's edits since `revision`,
    /// dropping those whose text an edit replaced, even in part.
    fn follow(&mut self, buffer: &markaround_text::Buffer) {
        let since = std::mem::replace(&mut self.revision, buffer.revision());
        if since == self.revision || self.ranges.is_empty() {
            return;
        }
        let affordable = buffer
            .edit_count_since(since)
            .is_some_and(|n| n.saturating_mul(self.ranges.len()) <= MAP_BUDGET);
        let ranges = Arc::make_mut(&mut self.ranges);
        let Some(edits) = buffer.edits_since(since).filter(|_| affordable) else {
            ranges.clear();
            self.more = false;
            return;
        };
        for (at, removed, inserted) in edits {
            ranges.retain_mut(|r| {
                // Text inserted at either end, or inside, is not part of a
                // match: an insertion inside one ends it.
                if removed == 0 && at > r.start && at < r.end {
                    return false;
                }
                crate::agent_edit::follow_span(r, at, removed, inserted)
            });
        }
    }
}

/// How a view's matches stand, for the bar's count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FindCount {
    /// The match the selection is on, from 0.
    pub(crate) current: Option<usize>,
    pub(crate) total: usize,
    /// There were more than `total`.
    pub(crate) more: bool,
}

/// What Replace did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Replaced {
    /// The selection was on no match: Replace went to the next one first,
    /// changing nothing.
    WentToMatch,
    /// There is no match to replace.
    NoMatch,
    /// The current match was replaced (or, `skipped`, left alone: it
    /// crosses a table's cells); the next one is selected.
    Done { skipped: bool },
}

/// What Replace All did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReplacedAll {
    pub(crate) replaced: usize,
    /// Matches in tables left alone: across cells or on the structure.
    pub(crate) skipped: usize,
}

/// A top-level table: its span (from its first line's start to its last
/// line's end) and its grid model, when it has one.
pub(crate) type TableAt = (Range<usize>, Option<Rc<TableModel>>);

/// The edits that replace some matches.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Plan<'w> {
    /// Sorted, disjoint replacements of the text, each on char boundaries;
    /// none that would change nothing. A literal replacement is borrowed,
    /// not copied for each match.
    pub(crate) edits: Vec<(Range<usize>, Cow<'w, str>)>,
    pub(crate) replaced: usize,
    pub(crate) skipped: usize,
    /// Where the new text of the last match replaced ends, in the text
    /// after the edits. Exact only when one match is replaced.
    pub(crate) landed_end: Option<usize>,
}

/// Plan replacing `matches` (sorted, disjoint, on char boundaries of
/// `text`) by what `with` gives each, `tables` being `text`'s top-level
/// tables in order. A match `with` gives nothing for is left alone.
pub(crate) fn plan<'w>(
    text: &str,
    matches: &[Range<usize>],
    tables: &[TableAt],
    mut with: impl FnMut(&Range<usize>) -> Option<Cow<'w, str>>,
) -> Plan<'w> {
    let mut p = Plan::default();
    // The amount the edits so far lengthened the text by, for `landed_end`.
    let mut grown: isize = 0;
    let mut i = 0;
    while let Some(m) = matches.get(i) {
        let t = tables.partition_point(|(span, _)| span.end < m.start);
        let table = tables
            .get(t)
            .filter(|(span, _)| span.start <= m.start && m.end <= span.end);
        let Some((span, model)) = table else {
            i += 1;
            let Some(new) = with(m) else { continue };
            p.replaced += 1;
            p.landed_end = Some(shift(m.start + new.len(), grown));
            if text.get(m.clone()) != Some(&*new) {
                grown += new.len() as isize - m.len() as isize;
                p.edits.push((m.clone(), new));
            }
            continue;
        };
        // Every match in this table: matches never span lines, so each is
        // inside it or outside.
        let n = matches
            .get(i..)
            .unwrap_or_default()
            .iter()
            .take_while(|r| r.end <= span.end)
            .count();
        let inside = matches.get(i..i + n).unwrap_or_default();
        i += n;
        let Some(model) = model else {
            p.skipped += n;
            continue;
        };
        let Some(table_text) = text.get(span.clone()) else {
            p.skipped += n;
            continue;
        };
        let done = table_edit(table_text, span.start, model, inside, &mut with);
        p.replaced += done.replaced;
        p.skipped += done.skipped;
        if let Some(end) = done.landed_end {
            p.landed_end = Some(shift(span.start + end, grown));
        }
        if let Some((r, new)) = done.edit {
            grown += new.len() as isize - r.len() as isize;
            p.edits.push((r, Cow::Owned(new)));
        }
    }
    p
}

fn shift(o: usize, by: isize) -> usize {
    o.saturating_add_signed(by)
}

/// One table's matches, replaced through Cell Edits.
struct TableDone {
    /// The table's text changed, as its smallest replacement.
    edit: Option<(Range<usize>, String)>,
    replaced: usize,
    skipped: usize,
    /// Where the last replaced match's new text ends, from the table's
    /// start, in its new text.
    landed_end: Option<usize>,
}

/// A match as table offsets, with its new text.
type Piece = (Range<usize>, String);

/// Replace `matches` (document offsets, all inside the table at `start`)
/// in `table_text` through the table's grid model, one Cell Edit per cell:
/// each cell's text (without its padding, which is structure) with its
/// matches replaced is spliced in as typing would (escaped, re-padded),
/// bottom row first, so the rows above keep their offsets; a row with
/// several cells is read again (alone, `reread_row`) after each, and if
/// it no longer reads as a table row its remaining matches are skipped.
/// The table's new text is put together once: linear in its length.
fn table_edit<'w>(
    table_text: &str,
    start: usize,
    model: &TableModel,
    matches: &[Range<usize>],
    with: &mut impl FnMut(&Range<usize>) -> Option<Cow<'w, str>>,
) -> TableDone {
    let t = &model.table;
    let bytes = table_text.as_bytes();
    // A boundary just before a `|` that an odd run of backslashes escapes
    // splits the escape (as `markaround_table` reads escapes).
    let splits_escape = |o: usize| {
        bytes.get(o) == Some(&b'|')
            && bytes
                .get(..o)
                .unwrap_or_default()
                .iter()
                .rev()
                .take_while(|&&b| b == b'\\')
                .count()
                % 2
                == 1
    };
    // The matches each cell holds, in order: (row, col, its matches as
    // table offsets, with their new text).
    let mut cells: Vec<(usize, usize, Vec<Piece>)> = vec![];
    let mut skipped = 0;
    for m in matches {
        let r = m.start - start..m.end - start;
        // Inside the cell's text: its padding is the table's structure.
        let place = t.cell_at(r.start).and_then(|(row, col)| {
            let x = t.cell_range(row, col)?;
            (x.start <= r.start && r.end <= x.end).then_some((row, col))
        });
        let Some((row, col)) = place.filter(|_| !splits_escape(r.start) && !splits_escape(r.end))
        else {
            skipped += 1;
            continue;
        };
        let Some(new) = with(m).map(Cow::into_owned) else {
            continue;
        };
        match cells.last_mut() {
            Some((pr, pc, list)) if (*pr, *pc) == (row, col) => list.push((r, new)),
            _ => cells.push((row, col, vec![(r, new)])),
        }
    }
    // Each changed row's line (table offsets, without its line break) and
    // its new text, bottom row first; the table is put together once, at
    // the end, so the work is linear in the table and its matches.
    let mut rows: Vec<(Range<usize>, String)> = vec![];
    let mut replaced = 0;
    // Where the last cell's (in document order) replaced text ends, from
    // the table's start, before the rows below it changed: rows below never
    // move it.
    let mut landed_end = None;
    for (row, col, list) in cells.iter().rev() {
        let Some(line) = t.row_line(*row) else {
            skipped += list.len();
            continue;
        };
        // A row not changed yet reads as in the model; one already changed
        // (a cell to the right of this one) is read again, alone. `base` is
        // where the row's line starts in `table`'s text.
        let reread;
        let (table, at_row, base, cur) = match rows.last() {
            Some((l, text)) if *l == line => {
                reread = reread_row(table_text, t, *row, text);
                let Some((table, at_row, base)) = &reread else {
                    skipped += list.len();
                    continue;
                };
                (table, *at_row, *base, text.as_str())
            }
            _ => (
                t,
                *row,
                line.start,
                table_text.get(line.clone()).unwrap_or_default(),
            ),
        };
        let (Some(x), Some(old_x)) = (table.cell_range(at_row, *col), t.cell_range(*row, *col))
        else {
            skipped += list.len();
            continue;
        };
        // The cell's text, as it was and as it is now: a cell to its right
        // may have moved it, but not changed it.
        let now = cur.get(x.start.saturating_sub(base)..x.end.saturating_sub(base));
        let (Some(was), Some(now)) = (table_text.get(old_x.clone()), now) else {
            skipped += list.len();
            continue;
        };
        if was != now || x.start < base {
            skipped += list.len();
            continue;
        }
        let mut raw = String::with_capacity(was.len());
        let mut at = old_x.start;
        for (r, new) in list {
            raw.push_str(table_text.get(at..r.start).unwrap_or_default());
            raw.push_str(new);
            at = r.end;
        }
        let tail = table_text.get(at..old_x.end).unwrap_or_default();
        // The new text ends where the cell's tail begins, once escaped.
        let Ok(patch) = table.cell_splice(at_row, *col, 0..was.len(), &format!("{raw}{tail}"))
        else {
            skipped += list.len();
            continue;
        };
        // The patch rewrites this row's line, as `table` has it.
        if patch.line != (base..base + cur.len()) {
            skipped += list.len();
            continue;
        }
        replaced += list.len();
        if landed_end.is_none() {
            // The patch puts its whole insert (the cell's text) at
            // `inserted`, from the line's start; the tail is the unchanged
            // end of it.
            let tail_escaped = escaped_len(tail);
            landed_end = Some(line.start + patch.inserted.end.saturating_sub(tail_escaped));
        }
        match rows.last_mut() {
            Some((l, text)) if *l == line => *text = patch.text,
            _ => rows.push((line, patch.text)),
        }
    }
    // Every match skipped: nothing to put together, nor to compare.
    if rows.is_empty() {
        return TableDone {
            edit: None,
            replaced,
            skipped,
            landed_end,
        };
    }
    let mut out = String::with_capacity(table_text.len());
    let mut at = 0;
    for (line, text) in rows.iter().rev() {
        out.push_str(table_text.get(at..line.start).unwrap_or_default());
        out.push_str(text);
        at = line.end;
    }
    out.push_str(table_text.get(at..).unwrap_or_default());
    let edit = smallest_edit(table_text, &out)
        .map(|(r, new)| (start + r.start..start + r.end, new.to_string()));
    TableDone {
        edit,
        replaced,
        skipped,
        landed_end,
    }
}

/// Table `t`'s row `row` (the header is row 0), read again with `text` as
/// its line: parsed alone after the header and delimiter rows, as a table
/// of its own, so the cost is the row's, not the table's. Returns that
/// table, the row's index in it and where its line starts in it; `None`
/// if `text` no longer reads as a row of the table.
fn reread_row(
    table_text: &str,
    t: &markaround_table::Table,
    row: usize,
    text: &str,
) -> Option<(markaround_table::Table, usize, usize)> {
    let delim = table_text.get(t.delimiter_line())?;
    let (mini, at_row, base) = if row == 0 {
        (format!("{text}\n{delim}"), 0, 0)
    } else {
        let header = table_text.get(t.row_line(0)?)?;
        let base = header.len() + 1 + delim.len() + 1;
        (format!("{header}\n{delim}\n{text}"), 1, base)
    };
    let table = markaround_table::Table::parse(&mini)?;
    // It must read the row as all of its line, and nothing after it.
    (table.rows() == at_row + 1 && table.row_line(at_row)? == (base..base + text.len()))
        .then_some((table, at_row, base))
}

/// How long `s` is with its pipes escaped as a cell writes them.
fn escaped_len(s: &str) -> usize {
    let mut n = 0;
    let mut esc = false;
    for c in s.chars() {
        if c == '|' && !esc {
            n += 1;
        }
        n += c.len_utf8();
        esc = c == '\\' && !esc;
    }
    n
}

/// The smallest replacement turning `old` into `new`: their common start
/// and end stay. `None` if they are the same.
pub(crate) fn smallest_edit<'a>(old: &str, new: &'a str) -> Option<(Range<usize>, &'a str)> {
    if old == new {
        return None;
    }
    let (o, n) = (old.as_bytes(), new.as_bytes());
    let mut pre = o.iter().zip(n).take_while(|(a, b)| a == b).count();
    while !(old.is_char_boundary(pre) && new.is_char_boundary(pre)) {
        pre -= 1;
    }
    let max_suf = o.len().min(n.len()) - pre;
    let mut suf = o
        .iter()
        .rev()
        .zip(n.iter().rev())
        .take(max_suf)
        .take_while(|(a, b)| a == b)
        .count();
    while !(old.is_char_boundary(o.len() - suf) && new.is_char_boundary(n.len() - suf)) {
        suf -= 1;
    }
    Some((
        pre..o.len() - suf,
        new.get(pre..n.len() - suf).unwrap_or_default(),
    ))
}

impl Editor {
    /// Give view `view` its Find Bar's matches, or none (the bar closed).
    pub(crate) fn set_find_marks(&mut self, view: crate::views::ViewId, marks: Option<FindMarks>) {
        self.with_view(view, |e| e.find = marks);
    }

    /// View `view` shows Find Bar matches.
    pub(crate) fn has_find_marks(&self, view: crate::views::ViewId) -> bool {
        if view == self.view {
            self.find.is_some()
        } else {
            self.parked_find(view)
        }
    }

    /// View `view`'s matches as the bar counts them, carried to the text
    /// as it is now.
    pub(crate) fn find_count(&mut self, view: crate::views::ViewId) -> Option<FindCount> {
        self.with_view(view, |e| {
            let sel = e.sel();
            let marks = e.find_marks_now()?;
            Some(FindCount {
                current: current_of(&marks.ranges, &sel),
                total: marks.ranges.len(),
                more: marks.more,
            })
        })
        .flatten()
    }

    /// The resident view's matches, carried to the current text.
    fn find_marks_now(&mut self) -> Option<&FindMarks> {
        let buffer = &self.buffer;
        let marks = self.find.as_mut()?;
        marks.follow(buffer);
        Some(marks)
    }

    /// The resident view's matches that overlap `bytes` (the painted part
    /// of the text), each with whether it is the current one.
    /// Sorted by start.
    pub(crate) fn find_highlights(&mut self, bytes: Range<usize>) -> Vec<(Range<usize>, bool)> {
        let sel = self.sel();
        let Some(marks) = self.find_marks_now() else {
            return vec![];
        };
        let (r, past) = (marks.ranges.clone(), marks.past_cap());
        let from = r.partition_point(|m| m.end <= bytes.start);
        let to = r.partition_point(|m| m.start < bytes.end).max(from);
        let mut out: Vec<_> = r
            .get(from..to)
            .unwrap_or_default()
            .iter()
            .map(|m| (m.clone(), *m == sel))
            .collect();
        // Past the cap: those in the painted lines, found now.
        let last_end = r.last().map_or(0, |m| m.end);
        let end = bytes.end.min(self.buffer.len_bytes());
        if let Some(q) = past.filter(|_| end > last_end) {
            let start = bytes.start.max(last_end);
            let a = lf_line_start(&self.buffer, start);
            let z = lf_line_after(&self.buffer, end.saturating_sub(1).max(start));
            out.extend(
                matches_in(&self.buffer, &q, a..z)
                    .into_iter()
                    .filter(|m| m.start >= last_end && m.start < end && m.end > bytes.start)
                    .map(|m| {
                        let current = m == sel;
                        (m, current)
                    }),
            );
        }
        out
    }

    /// Go to the next (or previous) match in view `view`, from its
    /// selection, wrapping at the end: it is selected and scrolled into
    /// view. False when there is none.
    pub(crate) fn find_step(&mut self, view: crate::views::ViewId, forward: bool) -> bool {
        self.with_view(view, |e| {
            let sel = e.sel();
            let Some(marks) = e.find_marks_now() else {
                return false;
            };
            let (ranges, past) = (marks.ranges.clone(), marks.past_cap());
            let to = match past {
                Some(q) => step_past_cap(&e.buffer, &ranges, &q, &sel, forward),
                None => step(&ranges, &sel, forward),
            };
            let Some(to) = to else {
                return false;
            };
            e.select_match(to);
            true
        })
        .unwrap_or(false)
    }

    /// Select the match nearest the view's selection, at or after its
    /// start (else the first), as typing in the Find field does. False
    /// when there is none.
    pub(crate) fn find_nearest(&mut self, view: crate::views::ViewId) -> bool {
        self.with_view(view, |e| {
            let sel = e.sel();
            let Some(marks) = e.find_marks_now() else {
                return false;
            };
            let (r, past) = (marks.ranges.clone(), marks.past_cap());
            let i = r.partition_point(|m| m.start < sel.start);
            let last_end = r.last().map_or(0, |m| m.end);
            let to = r
                .get(i)
                .cloned()
                .or_else(|| past.and_then(|q| next_from(&e.buffer, &q, sel.start.max(last_end))))
                .or_else(|| r.first().cloned());
            let Some(to) = to else {
                return false;
            };
            e.select_match(to);
            true
        })
        .unwrap_or(false)
    }

    /// Select a match (offsets in the current text) and bring it into view.
    fn select_match(&mut self, r: Range<usize>) {
        if !(self.buffer.is_caret_boundary(r.start) && self.buffer.is_caret_boundary(r.end)) {
            return;
        }
        self.select_range(r);
        self.follow_caret = true;
    }

    /// Why this Document can't be changed by Replace now, if it can't.
    fn replace_lock(&self) -> Option<String> {
        if let Some(why) = &self.read_only {
            return Some(why.clone());
        }
        if self.live.mode == crate::live::ViewMode::Reading {
            return Some("Reading Mode is find-only.".into());
        }
        if self.closing || self.saving_as || self.any_view_asks_about_a_table() {
            return Some("A dialog is open on this Document.".into());
        }
        None
    }

    /// Replace the current match in view `view` (the one its selection is
    /// on, checked against the text now) with `with` (`find::expand`d),
    /// then select the next match after its new text. With the selection on
    /// no match, select the next one instead. `Err` says why the Document
    /// can't be changed.
    pub(crate) fn find_replace(
        &mut self,
        view: crate::views::ViewId,
        query: &Query,
        with: &str,
    ) -> Result<Replaced, String> {
        self.with_view(view, |e| e.replace_current(query, with))
            .unwrap_or(Ok(Replaced::NoMatch))
    }

    fn replace_current(&mut self, query: &Query, with: &str) -> Result<Replaced, String> {
        if let Some(why) = self.replace_lock() {
            return Err(why);
        }
        let text = self.buffer.text();
        let sel = self.sel();
        if !find::is_match(query, &text, &sel) {
            let next =
                find::find_at(query, &text, sel.start).or_else(|| find::find_at(query, &text, 0));
            return Ok(match next {
                Some(r) => {
                    self.select_match(r);
                    Replaced::WentToMatch
                }
                None => Replaced::NoMatch,
            });
        }
        let tables = self.tables_around(&text, sel.start);
        let p = plan(&text, std::slice::from_ref(&sel), &tables, |m| {
            find::expand(query, &text, m, with).map(Cow::Owned)
        });
        let skipped = p.skipped > 0;
        let next = if skipped {
            find::find_at(query, &text, sel.end).or_else(|| find::find_at(query, &text, 0))
        } else {
            self.apply_plan(&p);
            // The text changed: read it again only around the next match,
            // a run of lines at a time.
            let from = p.landed_end.unwrap_or(sel.end).min(self.buffer.len_bytes());
            next_from(&self.buffer, query, from).or_else(|| next_from(&self.buffer, query, 0))
        };
        let from = if skipped {
            sel.end
        } else {
            p.landed_end.unwrap_or(sel.end)
        };
        match next {
            Some(r) => self.select_match(r),
            None => {
                // Nothing left: the caret stays after the new text.
                if !skipped {
                    let o = self.buffer.caret_floor(from);
                    self.select_range(o..o);
                    self.settle_in_cell();
                }
            }
        }
        Ok(Replaced::Done { skipped })
    }

    /// Replace every match of `query` in the Document with `with`, as one
    /// undo step, finding them again in the text as it is now (uncapped).
    /// `Err` says why the Document can't be changed.
    pub(crate) fn find_replace_all(
        &mut self,
        view: crate::views::ViewId,
        query: &Query,
        with: &str,
    ) -> Result<ReplacedAll, String> {
        self.with_view(view, |e| {
            if let Some(why) = e.replace_lock() {
                return Err(why);
            }
            let text = e.buffer.text();
            let matches = find::find_all(query, &text, usize::MAX);
            if matches.is_empty() {
                return Ok(ReplacedAll {
                    replaced: 0,
                    skipped: 0,
                });
            }
            let tables = e.tables_now(&text);
            // The matches were found in this very text: not checked again.
            let mut expander = find::Expander::new(query, with);
            let p = plan(&text, &matches, &tables, |m| expander.at(&text, m));
            e.apply_plan(&p);
            Ok(ReplacedAll {
                replaced: p.replaced,
                skipped: p.skipped,
            })
        })
        .unwrap_or(Err("This view is closed.".into()))
    }

    /// The top-level tables, as `tables_now` gives them, that may hold
    /// offset `at`. In Source Mode, where no tables are kept, `tables_now`
    /// parses the whole Document; that is skipped when no line of the
    /// paragraph-like run holding `at` (its line and the non-blank lines
    /// straight above it, where a table's header and delimiter row would
    /// be: a table's later rows need no pipe) has a `|`.
    fn tables_around(&mut self, text: &str, at: usize) -> Vec<TableAt> {
        const LOOK_BACK: usize = 512;
        if !self.tables_kept() {
            let mut line = self.buffer.line_of(at.min(text.len()));
            let mut piped = false;
            for _ in 0..LOOK_BACK {
                let (a, z) = (self.buffer.line_start(line), self.buffer.line_end(line));
                let l = text.get(a..z).unwrap_or_default();
                if l.contains('|') {
                    piped = true;
                    break;
                }
                if l.trim().is_empty() || line == 0 {
                    break;
                }
                line -= 1;
            }
            // Ran out of lines to look at without an answer: parse.
            let unsure = !piped && line > 0 && {
                let (a, z) = (self.buffer.line_start(line), self.buffer.line_end(line));
                !text.get(a..z).unwrap_or_default().trim().is_empty()
            };
            if !piped && !unsure {
                return vec![];
            }
        }
        self.tables_now(text)
    }

    /// Make `p`'s edits as one undo step, as an Agent Edit is made: a
    /// composition is committed first, every view's caret and selection
    /// stay on their text, and the journal is written once.
    fn apply_plan(&mut self, p: &Plan) {
        if p.edits.is_empty() {
            return;
        }
        if self.marked.take().is_some() {
            self.buffer.commit_group();
        }
        let before = self.buffer.revision();
        let removed = match p.edits.as_slice() {
            [(r, _)] => self.buffer.slice(r.clone()),
            _ => None,
        };
        let edits: Vec<_> = p.edits.iter().map(|(r, s)| (r.clone(), &**s)).collect();
        // `plan` gives sorted, disjoint ranges on char boundaries of this
        // very text, so the Buffer refuses nothing; were it to, nothing
        // changed.
        if self.buffer.replace_all(&edits).is_err() {
            return;
        }
        let mut o = [self.caret, self.anchor];
        self.buffer.map_offsets(before, &mut o);
        [self.caret, self.anchor] = o;
        match (p.edits.as_slice(), removed) {
            ([(r, new)], Some(removed)) => {
                self.live
                    .lens
                    .edited(&self.buffer, r.start, &removed, new.len());
                self.live
                    .note_edit(&self.buffer, r.start, removed, new.len());
            }
            _ => self.live.reset(),
        }
        self.goal_x = None;
        self.after_edit();
        // A lone caret stays in a cell, off a pipe a Cell Edit added.
        self.settle_in_cell();
    }
}

/// The start of the line (as a match reads lines: up to a `\n`) holding
/// `o`. The Buffer's lines also end at a lone CR, which a match may cross.
fn lf_line_start(b: &markaround_text::Buffer, o: usize) -> usize {
    let mut line = b.line_of(o.min(b.len_bytes()));
    loop {
        let s = b.line_start(line);
        if line == 0 || s == 0 || b.slice(s - 1..s).as_deref() == Some("\n") {
            return s;
        }
        line -= 1;
    }
}

/// The start of the line after the one holding `o` (as `lf_line_start`
/// reads lines), or the text's end.
fn lf_line_after(b: &markaround_text::Buffer, o: usize) -> usize {
    let mut line = b.line_of(o.min(b.len_bytes())) + 1;
    loop {
        if line >= b.len_lines() {
            return b.len_bytes();
        }
        let s = b.line_start(line);
        if b.slice(s - 1..s).as_deref() == Some("\n") {
            return s;
        }
        line += 1;
    }
}

/// The matches of `q` in `lines`, which start and end at line starts (as
/// `lf_line_start` reads lines), as offsets of the whole text. A match
/// never crosses a line and reads no text before its line's start, so
/// these are exactly the whole text's matches there (a property test
/// holds it to that).
fn matches_in(b: &markaround_text::Buffer, q: &Query, lines: Range<usize>) -> Vec<Range<usize>> {
    let a = lines.start;
    let Some(s) = b.slice(lines) else {
        return vec![];
    };
    find::find_all(q, &s, usize::MAX)
        .into_iter()
        .map(|r| r.start + a..r.end + a)
        .collect()
}

/// The first bytes read at once looking for a match past the cap; each
/// further look reads twice as many.
#[cfg(not(test))]
fn scan_first() -> usize {
    64 << 10
}

#[cfg(test)]
thread_local! {
    /// `scan_first`, which a test makes small to walk many windows.
    static SCAN_FIRST: std::cell::Cell<usize> = const { std::cell::Cell::new(64 << 10) };
}

#[cfg(test)]
fn scan_first() -> usize {
    SCAN_FIRST.with(|s| s.get())
}

/// The first match of `q` starting at or after `from`, read from the text
/// now a growing run of lines at a time.
fn next_from(b: &markaround_text::Buffer, q: &Query, from: usize) -> Option<Range<usize>> {
    let len = b.len_bytes();
    let mut a = lf_line_start(b, from);
    let mut w = scan_first();
    while a < len {
        let z = lf_line_after(b, a.saturating_add(w).min(len).saturating_sub(1).max(a));
        if let Some(m) = matches_in(b, q, a..z).into_iter().find(|m| m.start >= from) {
            return Some(m);
        }
        a = z;
        w = w.saturating_mul(2);
    }
    None
}

/// The last match of `q` ending at or before `before` and starting at or
/// after `floor`, read back from `before` a growing run of lines at a
/// time, never before `floor`'s line.
fn prev_before(
    b: &markaround_text::Buffer,
    q: &Query,
    before: usize,
    floor: usize,
) -> Option<Range<usize>> {
    let floor_line = lf_line_start(b, floor);
    let mut z = lf_line_after(b, before);
    let mut w = scan_first();
    while z > floor_line {
        let a = lf_line_start(b, z.saturating_sub(w).max(floor_line).min(z - 1));
        let found = matches_in(b, q, a..z)
            .into_iter()
            .rfind(|m| m.end <= before && m.start >= floor);
        if found.is_some() {
            return found;
        }
        z = a;
        w = w.saturating_mul(2);
    }
    None
}

/// `step` when there are matches past the ones kept (`ranges`): those
/// after the last one kept are found in `b`'s text now, so every match is
/// reached, in order, and the walk wraps at the Document's ends.
fn step_past_cap(
    b: &markaround_text::Buffer,
    ranges: &[Range<usize>],
    q: &Query,
    sel: &Range<usize>,
    forward: bool,
) -> Option<Range<usize>> {
    let last_end = ranges.last().map_or(0, |m| m.end);
    if forward {
        let from = if sel.is_empty() { sel.start } else { sel.end };
        let i = ranges.partition_point(|m| m.start < from);
        ranges
            .get(i)
            .cloned()
            .or_else(|| next_from(b, q, from.max(last_end)))
            .or_else(|| ranges.first().cloned())
    } else {
        if sel.start > last_end {
            if let Some(m) = prev_before(b, q, sel.start, last_end) {
                return Some(m);
            }
        }
        let i = ranges.partition_point(|m| m.end <= sel.start);
        if let Some(m) = i.checked_sub(1).and_then(|i| ranges.get(i)) {
            return Some(m.clone());
        }
        // Before the first: wrap to the Document's last match.
        prev_before(b, q, b.len_bytes(), last_end).or_else(|| ranges.last().cloned())
    }
}

/// The match `sel` is exactly, if any.
fn current_of(ranges: &[Range<usize>], sel: &Range<usize>) -> Option<usize> {
    let i = ranges.partition_point(|m| m.start < sel.start);
    ranges.get(i).filter(|m| *m == sel).map(|_| i)
}

/// The match after (or before) the selection `sel`, wrapping around.
fn step(ranges: &[Range<usize>], sel: &Range<usize>, forward: bool) -> Option<Range<usize>> {
    let to = if forward {
        // The first match starting at or after the selection's end; a
        // match the selection is on ends there, so it is never chosen
        // again.
        let i = ranges.partition_point(|m| m.start < sel.end);
        let i = if sel.is_empty() {
            ranges.partition_point(|m| m.start < sel.start)
        } else {
            i
        };
        ranges.get(i).or_else(|| ranges.first())
    } else {
        let i = ranges.partition_point(|m| m.end <= sel.start);
        // A caret inside a match: the one before it.
        i.checked_sub(1)
            .and_then(|i| ranges.get(i))
            .or_else(|| ranges.last())
    };
    to.cloned()
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;
    use markaround_search::fulltext::QueryOptions;
    use markaround_text::Buffer;

    fn query(s: &str, regex: bool) -> Query {
        Query::with_spaces(
            s,
            QueryOptions {
                regex,
                match_case: true,
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap()
    }

    /// `text` with every match of `q` replaced by `with`, as `plan` makes
    /// it, and how many were replaced and skipped.
    fn replace_all(text: &str, q: &Query, with: &str) -> (String, usize, usize) {
        let buffer = Buffer::open(text.as_bytes()).unwrap();
        let text = buffer.text();
        let tables = tables_of(&buffer);
        let matches = find::find_all(q, &text, usize::MAX);
        let p = plan(&text, &matches, &tables, |m| {
            find::expand(q, &text, m, with).map(Cow::Owned)
        });
        let mut out = text.clone();
        for (r, new) in p.edits.iter().rev() {
            out.replace_range(r.clone(), new);
        }
        (out, p.replaced, p.skipped)
    }

    fn tables_of(buffer: &Buffer) -> Vec<TableAt> {
        let blocks = markaround_syntax::BlockIndex::parse(&buffer.text());
        blocks
            .blocks()
            .iter()
            .filter(|b| b.kind == markaround_syntax::BlockKind::Table)
            .map(|b| {
                let first = buffer.line_of(b.range.start);
                let last = buffer.line_of(b.range.end - 1);
                let span = buffer.line_start(first)..buffer.line_end(last);
                let model = TableModel::build(&buffer.slice(span.clone()).unwrap()).map(Rc::new);
                (span, model)
            })
            .collect()
    }

    #[test]
    fn plain_matches_change_only_their_bytes() {
        let text = "\u{feff}cat cat\r\n\r\n  cat.\r\n";
        let (out, n, s) = replace_all(text, &query("cat", false), "dog");
        assert_eq!(out, "dog dog\r\n\r\n  dog.\r\n");
        assert_eq!((n, s), (3, 0));
        // A replacement equal to the match changes nothing, but counts.
        let buffer = Buffer::open(b"a a").unwrap();
        let q = query("a", false);
        let m = find::find_all(&q, "a a", 9);
        let p = plan("a a", &m, &tables_of(&buffer), |_| Some("a".into()));
        assert_eq!((p.edits.len(), p.replaced), (0, 2));
    }

    #[test]
    fn landed_end_is_after_the_new_text() {
        let text = "foo x foo\n";
        let p = plan(text, std::slice::from_ref(&(6..9)), &[], |_| {
            Some("foobar".into())
        });
        assert_eq!(p.landed_end, Some(12));
        let p = plan(text, std::slice::from_ref(&(0..3)), &[], |_| {
            Some("f".into())
        });
        assert_eq!(p.landed_end, Some(1));
    }

    #[test]
    fn a_match_in_a_cell_is_a_cell_edit() {
        let text = "before cat\n\n| a | b |\n|---|---|\n| cat | x |\n| y | cat |\n\nafter cat\n";
        let (out, n, s) = replace_all(text, &query("cat", false), "a|b");
        assert_eq!(
            out,
            "before a|b\n\n| a | b |\n|---|---|\n| a\\|b | x |\n| y | a\\|b |\n\nafter a|b\n"
        );
        assert_eq!((n, s), (4, 0));
        // Each table row is still one row of the same table.
        let t = markaround_table::Table::parse(
            &out[out.find("| a |").unwrap()..out.find("\n\nafter").unwrap()],
        )
        .unwrap();
        assert_eq!((t.rows(), t.cols()), (3, 2));
    }

    #[test]
    fn matches_across_cells_or_on_the_structure_are_skipped() {
        let text = "| ab | cd |\n|----|----|\n| ab | cd | over |\n";
        // Across the pipe between two cells.
        let (out, n, s) = replace_all(text, &query(r"b \| c", true), "X");
        assert_eq!((out.as_str(), n, s), (text, 0, 2));
        // The delimiter row and the pipes themselves.
        let (out, n, s) = replace_all(text, &query("-", false), "=");
        assert_eq!((out.as_str(), n, s), (text, 0, 8));
        let (_, n, s) = replace_all(text, &query("|", false), "!");
        assert_eq!((n, s), (0, 10));
        // An Overflow Cell (past the header's two columns).
        let (out, n, s) = replace_all(text, &query("over", false), "x");
        assert_eq!((out.as_str(), n, s), (text, 0, 1));
        // Cells are still replaced around the skipped ones.
        let (out, n, s) = replace_all(text, &query(r"cd \| over|ab", true), "Z");
        assert_eq!((n, s), (2, 1), "{out}");
        assert!(out.starts_with("| Z  | cd |\n"), "{out}");
    }

    #[test]
    fn several_matches_in_one_row_are_one_patch() {
        let text = "| aa | a |\n|---|---|\n| a a | aaa |\n";
        let (out, n, s) = replace_all(text, &query("a", false), "bb");
        assert_eq!(s, 0);
        assert_eq!(n, 8);
        let t = markaround_table::Table::parse(&out).unwrap();
        assert_eq!((t.rows(), t.cols()), (2, 2));
        let cell = |r, c| out[t.cell_range(r, c).unwrap()].to_string();
        assert_eq!(cell(0, 0), "bbbb");
        assert_eq!(cell(0, 1), "bb");
        assert_eq!(cell(1, 0), "bb bb");
        assert_eq!(cell(1, 1), "bbbbbb");
    }

    #[test]
    fn an_escaped_pipe_is_never_split() {
        let text = "| a\\|b | c |\n|---|---|\n| x | y |\n";
        // `\` alone would unescape the pipe.
        let (out, n, s) = replace_all(text, &query("\\", false), "");
        assert_eq!((out.as_str(), n, s), (text, 0, 1));
        // The whole escape is fine, and a new pipe is escaped.
        let (out, n, _) = replace_all(text, &query("a\\|b", false), "p|q");
        assert_eq!(n, 1);
        assert!(out.starts_with("| p\\|q | c |\n"), "{out}");
    }

    #[test]
    fn padding_is_structure_not_cell_text() {
        // Two spaces of padding are no match to replace: nothing changes,
        // and nothing is counted replaced.
        let text = "| a     | b |\n|---|---|\n";
        let (out, n, s) = replace_all(text, &query("  ", false), " ");
        assert_eq!((out.as_str(), n, s), (text, 0, 2));
        // A space inside the text is replaced; the padding on either side
        // is left as it was, never turned into text.
        let text = "| a b   | c |\n|---|---|\n";
        let (out, n, s) = replace_all(text, &query(" ", false), "-");
        assert_eq!(out, "| a-b   | c |\n|---|---|\n");
        assert_eq!((n, s), (1, 6));
        let t = markaround_table::Table::parse(&out).unwrap();
        assert_eq!(out[t.cell_range(0, 0).unwrap()].to_string(), "a-b");
    }

    #[test]
    fn an_escaped_backslash_before_a_pipe_is_no_escape() {
        // `\\|`: the backslashes escape each other and the pipe is the
        // cell's, so a match ending before it splits nothing.
        let text = "| ab\\\\ | c |\n|---|---|\n| ab\\\\| c |\n";
        let (out, n, s) = replace_all(text, &query("b\\\\", false), "X");
        assert_eq!((n, s), (2, 0), "{out}");
        assert!(out.starts_with("| aX "), "{out}");
        let t = markaround_table::Table::parse(&out).unwrap();
        assert_eq!((t.rows(), t.cols()), (2, 2));
        assert_eq!(out[t.cell_range(1, 0).unwrap()].to_string(), "aX");
        // Three: the last one escapes the pipe, which stays whole.
        let text = "| a\\\\\\|b | c |\n|---|---|\n";
        let (out, n, s) = replace_all(text, &query("a\\\\\\", false), "");
        assert_eq!((out.as_str(), n, s), (text, 0, 1));
    }

    #[test]
    fn landed_end_in_a_cell_is_after_the_escaped_text() {
        let text = "| ab cd |\n|---|\n";
        let buffer = Buffer::open(text.as_bytes()).unwrap();
        let p = plan(
            text,
            std::slice::from_ref(&(2..4)),
            &tables_of(&buffer),
            |_| Some("x|y".into()),
        );
        let mut out = text.to_string();
        for (r, new) in p.edits.iter().rev() {
            out.replace_range(r.clone(), new);
        }
        assert_eq!(out, "| x\\|y cd |\n|---|\n");
        assert_eq!(&out[..p.landed_end.unwrap()], "| x\\|y");
    }

    /// `table_edit` as it was: each changed row read again by parsing the
    /// whole table (quadratic), kept to check the linear one against.
    fn table_edit_by_reparse<'w>(
        table_text: &str,
        start: usize,
        model: &TableModel,
        matches: &[Range<usize>],
        with: &mut impl FnMut(&Range<usize>) -> Option<Cow<'w, str>>,
    ) -> TableDone {
        let t = &model.table;
        let bytes = table_text.as_bytes();
        // A boundary just before a `|` that an odd run of backslashes escapes
        // splits the escape (as `markaround_table` reads escapes).
        let splits_escape = |o: usize| {
            bytes.get(o) == Some(&b'|')
                && bytes
                    .get(..o)
                    .unwrap_or_default()
                    .iter()
                    .rev()
                    .take_while(|&&b| b == b'\\')
                    .count()
                    % 2
                    == 1
        };
        // The matches each cell holds, in order: (row, col, its matches as
        // table offsets, with their new text).
        let mut cells: Vec<(usize, usize, Vec<Piece>)> = vec![];
        let mut skipped = 0;
        for m in matches {
            let r = m.start - start..m.end - start;
            // Inside the cell's text: its padding is the table's structure.
            let place = t.cell_at(r.start).and_then(|(row, col)| {
                let x = t.cell_range(row, col)?;
                (x.start <= r.start && r.end <= x.end).then_some((row, col))
            });
            let Some((row, col)) =
                place.filter(|_| !splits_escape(r.start) && !splits_escape(r.end))
            else {
                skipped += 1;
                continue;
            };
            let Some(new) = with(m).map(Cow::into_owned) else {
                continue;
            };
            match cells.last_mut() {
                Some((pr, pc, list)) if (*pr, *pc) == (row, col) => list.push((r, new)),
                _ => cells.push((row, col, vec![(r, new)])),
            }
        }
        let mut out = table_text.to_string();
        let mut last_row = None;
        let mut replaced = 0;
        // Where the last cell's (in document order) replaced text ends, from
        // the table's start, before the rows below it changed: rows below never
        // move it.
        let mut landed_end = None;
        for (row, col, list) in cells.iter().rev() {
            // Rows above the ones changed keep their offsets, so the model
            // still reads them; a row already changed is read again.
            let reread;
            let table = if last_row == Some(*row) {
                reread = markaround_table::Table::parse(&out);
                match &reread {
                    Some(table) => table,
                    None => {
                        skipped += list.len();
                        continue;
                    }
                }
            } else {
                t
            };
            last_row = Some(*row);
            let (Some(x), Some(old_x)) = (table.cell_range(*row, *col), t.cell_range(*row, *col))
            else {
                skipped += list.len();
                continue;
            };
            // The cell's text, as it was, with its matches replaced.
            let (Some(was), Some(now)) = (table_text.get(old_x.clone()), out.get(x.clone())) else {
                skipped += list.len();
                continue;
            };
            if was != now {
                skipped += list.len();
                continue;
            }
            let mut raw = String::with_capacity(was.len());
            let mut at = old_x.start;
            for (r, new) in list {
                raw.push_str(table_text.get(at..r.start).unwrap_or_default());
                raw.push_str(new);
                at = r.end;
            }
            let tail = table_text.get(at..old_x.end).unwrap_or_default();
            // The new text ends where the cell's tail begins, once escaped.
            let Ok(patch) = table.cell_splice(*row, *col, 0..was.len(), &format!("{raw}{tail}"))
            else {
                skipped += list.len();
                continue;
            };
            let Some(_) = out.get(patch.line.clone()) else {
                skipped += list.len();
                continue;
            };
            out.replace_range(patch.line.clone(), &patch.text);
            replaced += list.len();
            if landed_end.is_none() {
                // The patch puts its whole insert (the cell's text) at
                // `inserted`; the tail is the unchanged end of it.
                let tail_escaped = escaped_len(tail);
                landed_end =
                    Some(patch.line.start + patch.inserted.end.saturating_sub(tail_escaped));
            }
        }
        let edit = smallest_edit(table_text, &out)
            .map(|(r, new)| (start + r.start..start + r.end, new.to_string()));
        TableDone {
            edit,
            replaced,
            skipped,
            landed_end,
        }
    }

    /// A `TableDone`'s edit, counts and landing, to compare.
    type Outcome = (Option<(Range<usize>, String)>, usize, usize, Option<usize>);

    /// `plan`'s table edits, by `table_edit` and by the reference.
    fn both_table_edits(text: &str, q: &Query, with: &str) -> [Outcome; 2] {
        let buffer = Buffer::open(text.as_bytes()).unwrap();
        let text = buffer.text();
        let tables = tables_of(&buffer);
        let (span, model) = tables[0].clone();
        let model = model.unwrap();
        let matches: Vec<_> = find::find_all(q, &text, usize::MAX)
            .into_iter()
            .filter(|m| span.start <= m.start && m.end <= span.end)
            .collect();
        let table_text = &text[span.clone()];
        let mut w = |m: &Range<usize>| find::expand(q, &text, m, with).map(Cow::Owned);
        let a = table_edit(table_text, span.start, &model, &matches, &mut w);
        let b = table_edit_by_reparse(table_text, span.start, &model, &matches, &mut w);
        [
            (a.edit, a.replaced, a.skipped, a.landed_end),
            (b.edit, b.replaced, b.skipped, b.landed_end),
        ]
    }

    /// Found by the Neon review: with every match skipped, the table was
    /// still put together again and compared, for no edit.
    #[test]
    fn a_table_with_every_match_skipped_has_no_edit() {
        let text = "| ab | cd |\n|----|----|\n| ab | cd | over |\n";
        for (q, n) in [("-", 8), ("|", 10), ("over", 1)] {
            let [a, b] = both_table_edits(text, &query(q, false), "x");
            assert_eq!(a, (None, 0, n, None), "{q}");
            assert_eq!(a, b, "{q}");
        }
    }

    proptest::proptest! {
        /// Reading a changed row again alone gives what reading the whole
        /// table again gave: the same text, counts and landing.
        #[test]
        fn table_replace_reads_rows_as_the_whole_table_did(
            rows in proptest::collection::vec(
                proptest::collection::vec(
                    proptest::collection::vec(
                        proptest::sample::select(vec!['a', 'b', ' ', '|', '\\', '#', '-']),
                        0..6,
                    ),
                    1..5,
                ),
                1..5,
            ),
            lead in proptest::bool::ANY,
            trail in proptest::bool::ANY,
            which in 0usize..5,
            with in proptest::sample::select(vec!["", "a", "x|y", "\\", "  ", "# ", "-", "ab ab"]),
        ) {
            let line = |cells: &[String]| {
                format!(
                    "{}{}{}",
                    if lead { "|" } else { "" },
                    cells.join("|"),
                    if trail { "|" } else { "" }
                )
            };
            let header: Vec<String> = (0..rows[0].len()).map(|i| format!(" h{i} ")).collect();
            let delim: Vec<String> = header.iter().map(|_| "---".to_string()).collect();
            let mut text = format!("{}\n{}\n", line(&header), line(&delim));
            for r in &rows {
                let cells: Vec<String> = r.iter().map(|c| c.iter().collect()).collect();
                text.push_str(&line(&cells));
                text.push('\n');
            }
            let q = match which {
                0 => query("a", false),
                1 => query("b", false),
                2 => query(r"a\s*b?", true),
                3 => query(" ", false),
                _ => query(r"h\d", true),
            };
            if tables_of(&Buffer::open(text.as_bytes()).unwrap())
                .first()
                .is_none_or(|t| t.1.is_none())
            {
                return Ok(());
            }
            let [a, b] = both_table_edits(&text, &q, with);
            proptest::prop_assert_eq!(a, b, "{:?}", text);
        }
    }

    #[test]
    fn replace_all_in_a_large_table_is_linear() {
        // Found by the Greptile review: each row with two matched cells
        // parsed the whole table again, so 5,000 rows took seconds.
        let mut text = "| a | b | c |\n|---|---|---|\n".to_string();
        for i in 0..5_000 {
            text.push_str(&format!("| cat {i} | dog | cat |\n"));
        }
        let q = query("cat", false);
        let started = std::time::Instant::now();
        let (out, n, s) = replace_all(&text, &q, "a|b");
        let took = started.elapsed();
        assert_eq!((n, s), (10_000, 0));
        assert!(out.contains("| a\\|b 4999 | dog | a\\|b |\n"));
        // Linear work is milliseconds even in a debug build; the parse per
        // row took many seconds.
        assert!(took < std::time::Duration::from_secs(2), "{took:?}");
    }

    #[test]
    fn a_table_without_a_model_is_left_alone() {
        let text = "x\n";
        let p = plan(text, std::slice::from_ref(&(0..1)), &[(0..1, None)], |_| {
            Some("y".into())
        });
        assert_eq!((p.replaced, p.skipped, p.edits.len()), (0, 1, 0));
    }

    #[test]
    fn stepping_wraps_and_never_stays() {
        let r = vec![2..4, 6..8, 10..12];
        assert_eq!(step(&r, &(0..0), true), Some(2..4));
        assert_eq!(step(&r, &(2..4), true), Some(6..8));
        assert_eq!(step(&r, &(10..12), true), Some(2..4));
        assert_eq!(step(&r, &(3..3), true), Some(6..8));
        assert_eq!(step(&r, &(2..4), false), Some(10..12));
        assert_eq!(step(&r, &(6..8), false), Some(2..4));
        assert_eq!(step(&r, &(7..7), false), Some(2..4));
        assert_eq!(step(&[], &(0..0), true), None);
        assert_eq!(current_of(&r, &(6..8)), Some(1));
        assert_eq!(current_of(&r, &(6..7)), None);
    }

    #[test]
    fn past_the_cap_every_match_is_walked_in_order() {
        let text = "a a\nb a\r\na";
        let b = Buffer::open(text.as_bytes()).unwrap();
        let q = query("a", false);
        let all = find::find_all(&q, &b.text(), 99);
        assert_eq!(all, vec![0..1, 2..3, 6..7, 9..10]);
        // Only the first two kept, as the cap would.
        let kept = &all[..2];
        let walk = |sel: Range<usize>, forward| step_past_cap(&b, kept, &q, &sel, forward);
        assert_eq!(walk(2..3, true), Some(6..7));
        assert_eq!(walk(6..7, true), Some(9..10));
        assert_eq!(walk(9..10, true), Some(0..1), "wraps at the end");
        assert_eq!(walk(4..4, true), Some(6..7));
        assert_eq!(walk(9..10, false), Some(6..7));
        assert_eq!(walk(6..7, false), Some(2..3));
        assert_eq!(walk(0..1, false), Some(9..10), "wraps to the last");
        assert_eq!(walk(8..8, false), Some(6..7));
        // A caret inside a match past the cap: the next after it.
        let b2 = Buffer::open(b"x x\nabc abc").unwrap();
        let q2 = query("abc", false);
        let kept2 = [0..0; 0];
        assert_eq!(step_past_cap(&b2, &kept2, &q2, &(5..5), true), Some(8..11));
        assert_eq!(step_past_cap(&b2, &kept2, &q2, &(9..9), false), Some(4..7));
    }

    proptest::proptest! {
        /// Finding matches in a run of whole lines gives exactly the whole
        /// text's matches there, CRs and lone CRs included, and so do the
        /// walks forward and back from any offset.
        #[test]
        fn matches_in_lines_are_the_whole_texts(
            chars in proptest::collection::vec(
                proptest::sample::select(vec!['a', 'b', ' ', '\n', '\r', 'é', '|', '_']),
                0..48,
            ),
            which in 0usize..7,
            x in 0usize..64,
            y in 0usize..64,
            scan in 1usize..9,
        ) {
            // Windows of a few bytes, so the walks read many of them.
            SCAN_FIRST.with(|s| s.set(scan));
            let text: String = chars.into_iter().collect();
            let q = match which {
                0 => query("a", false),
                1 => query("a b", false),
                2 => query(r"\w+", true),
                3 => query(r"b$", true),
                4 => query(r"^a|\s+", true),
                5 => Query::with_spaces(
                    "a",
                    QueryOptions { whole_word: true, ..Default::default() },
                ).unwrap().unwrap(),
                _ => query(r"[^b]", true),
            };
            let b = Buffer::open(text.as_bytes()).unwrap();
            let text = b.text();
            let all = find::find_all(&q, &text, usize::MAX);
            let len = text.len();
            let (x, y) = (x.min(len), y.min(len));
            let (lo, hi) = (x.min(y), x.max(y));
            let (a, z) = (lf_line_start(&b, lo), lf_line_after(&b, hi));
            proptest::prop_assert!(a <= lo && (z >= hi || z == len));
            let want: Vec<_> = all.iter().filter(|m| m.start >= a && m.end <= z).cloned().collect();
            proptest::prop_assert_eq!(matches_in(&b, &q, a..z), want);
            let next = all.iter().find(|m| m.start >= x).cloned();
            proptest::prop_assert_eq!(next_from(&b, &q, x), next);
            let prev = all.iter().rev().find(|m| m.end <= hi && m.start >= lo).cloned();
            proptest::prop_assert_eq!(prev_before(&b, &q, hi, lo), prev);
        }
    }

    #[test]
    fn marks_follow_edits_and_drop_what_they_touch() {
        let mut b = Buffer::open(b"cat cat cat").unwrap();
        let mut m = FindMarks::new(b.revision(), vec![0..3, 4..7, 8..11], false, None);
        b.replace(0..0, "> ").unwrap();
        b.replace(7..8, "o").unwrap();
        m.follow(&b);
        assert_eq!(*m.ranges, vec![2..5, 10..13]);
        for r in m.ranges.iter() {
            assert_eq!(&b.text()[r.clone()], "cat");
        }
        // An insertion inside a match ends it.
        b.replace(11..11, "x").unwrap();
        m.follow(&b);
        assert_eq!(*m.ranges, vec![2..5]);
    }
}
