//! The commands behind the Ribbon, as edits of the Document, and the
//! formatting and block at the caret.

use super::*;

/// In Source Mode, the formatting at the caret in a block larger than this
/// is read from the lines around it only, so that typing in a list that is
/// a whole 5 MB Document does not parse all of it at every key.
pub(super) const LARGE_BLOCK: usize = 256 * 1024;
/// How many lines, at most, on each side.
pub(super) const NEAR_LINES: usize = 64;

/// The edit a command makes to `buffer` at the selection: one range of the
/// old text, its replacement, and the selection afterwards. Both are empty
/// when only the caret moves. `None` when the command changes nothing.
///
/// The command sees the whole lines the selection touches, widened to
/// `context` (the top-level blocks around the selection): inline syntax is
/// parsed in its block, so an indented list item is not taken for code and
/// a span crossing a line break is seen whole.
fn plan(
    buffer: &markaround_text::Buffer,
    cmd: Command,
    anchor: usize,
    caret: usize,
    context: Option<std::ops::Range<usize>>,
) -> Option<(std::ops::Range<usize>, String, usize, usize)> {
    let (s, e) = (anchor.min(caret), anchor.max(caret));
    if !buffer.is_caret_boundary(s) || !buffer.is_caret_boundary(e) {
        return None;
    }
    let (mut first, mut last) = (s, e);
    if let Some(c) = context.filter(|c| c.start <= c.end && c.end <= buffer.len_bytes()) {
        first = first.min(c.start);
        // A block's range may end after its line break: its last line is
        // the one before.
        last = last.max(c.end.saturating_sub(1).max(c.start));
    }
    // Whole lines, without the last one's terminator.
    let start = buffer.line_start(buffer.line_of(first));
    let end = buffer.line_end(buffer.line_of(last)).max(e);
    let region = buffer.slice(start..end)?;
    let out = commands::apply(cmd, &region, start, anchor, caret)?;
    if out.edits.is_empty() {
        return Some((out.caret..out.caret, String::new(), out.anchor, out.caret));
    }
    let (range, with) = out.splice(&region, start)?;
    Some((range, with, out.anchor, out.caret))
}

/// The Ribbon's derived state in an Editor: dropped on every edit.
#[derive(Default)]
pub(crate) struct FormatCache {
    /// The flags for (anchor, caret, View Mode).
    flags: Option<((usize, usize, ViewMode), F)>,
    /// The last block parsed, so moving the caret inside a long list does
    /// not parse it again.
    pub(super) block: Option<(ViewMode, BlockFormat)>,
    /// Whether CSV/TSV to Table can run, for (the text it would convert,
    /// the buffer revision).
    pub(crate) convertible: Option<((std::ops::Range<usize>, u64), bool)>,
}

impl Editor {
    /// Run a Home command as one undo step.
    pub(crate) fn run_command(&mut self, cmd: Command) {
        self.try_command(cmd);
    }

    /// `run_command`, returning whether it changed the text.
    pub(crate) fn try_command(&mut self, cmd: Command) -> bool {
        if self.locked() {
            return false;
        }
        self.end_composition();
        // Inside a code block, Markdown delimiters are text.
        if cmd.is_inline() && self.format_flags().contains(F::CODE_BLOCK) {
            return false;
        }
        // In a table cell, a block command would write at the row's line
        // start (into the cell, or breaking the table): only inline ones.
        if !cmd.is_inline() && self.cell_cursor().is_some() {
            return false;
        }
        let sel = self.sel();
        // Only inline commands read the blocks around the selection (a
        // span may run past it); block commands act on its own lines, and
        // a block may be a whole 5 MB list.
        let context = if cmd.is_inline() {
            match (self.block_around(sel.start), self.block_around(sel.end)) {
                (Some((a, _)), Some((b, _))) => Some(a.start..b.end.max(a.end)),
                (Some((a, _)), None) | (None, Some((a, _))) => Some(a),
                (None, None) => None,
            }
        } else {
            None
        };
        let Some((range, with, anchor, caret)) = plan(
            &self.buffer,
            cmd,
            self.view.anchor,
            self.view.caret,
            context,
        ) else {
            return false;
        };
        if range.is_empty() && with.is_empty() {
            self.move_to(caret, false, false);
            return false;
        }
        self.apply_planned(range, &with, anchor, caret)
    }

    /// Make the selected lines an alert of `kind`, or a quote again if they
    /// are one already (`alerts::alert`), as one undo step.
    pub(crate) fn run_alert(&mut self, kind: Alert) {
        if self.locked() {
            return;
        }
        self.end_composition();
        // Not inside a table cell or a code block, as the Ribbon has it.
        if self.cell_cursor().is_some() || self.format_flags().contains(F::CODE_BLOCK) {
            return;
        }
        let sel = self.sel();
        let buffer = &self.buffer;
        let lines = alerts::context(
            buffer.line_of(sel.start),
            buffer.line_of(sel.end),
            buffer.len_lines(),
            |l| buffer.line_text(l),
        );
        let start = buffer.line_start(lines.start);
        let end = buffer.line_end(lines.end - 1).max(sel.end);
        let newline = buffer.line_ending().as_str();
        let planned = buffer.slice(start..end).and_then(|region| {
            let (anchor, caret) = (self.view.anchor, self.view.caret);
            let out = alerts::alert(kind, &region, start, anchor, caret, newline)?;
            let (range, with) = out.splice(&region, start)?;
            Some((range, with, out.anchor, out.caret))
        });
        if let Some((range, with, anchor, caret)) = planned {
            self.apply_planned(range, &with, anchor, caret);
        }
    }

    /// Replace `range` with `with` as one undo step, then select
    /// `anchor`/`caret`, offsets in the text as planned. Returns whether
    /// the text changed.
    pub(crate) fn apply_planned(
        &mut self,
        range: std::ops::Range<usize>,
        with: &str,
        anchor: usize,
        caret: usize,
    ) -> bool {
        let Some(landed) = self.splice(range.clone(), with, true) else {
            return false;
        };
        // Typing after the command is a new undo step.
        self.buffer.commit_group();
        // A Cell Edit may write the text elsewhere than `range` (with the
        // cell's padding, or a pipe it adds before it): the command's
        // selection moves with it.
        let planned = range.start..range.start + with.len();
        let moved = |o: usize| {
            if o < planned.start {
                o
            } else if o <= planned.end {
                (landed.start + (o - planned.start)).min(landed.end)
            } else {
                (o + landed.end).saturating_sub(planned.end)
            }
        };
        let (anchor, caret) = (moved(anchor), moved(caret));
        // Offsets from the command are checked against the new text before
        // they become the selection.
        if self.buffer.is_caret_boundary(anchor) && self.buffer.is_caret_boundary(caret) {
            self.view.anchor = anchor;
            self.view.caret = caret;
        }
        true
    }

    /// The formatting at the selection, for the Ribbon. Cached until the
    /// selection, the View Mode or the text changes (`after_edit` drops it).
    pub(crate) fn format_flags(&mut self) -> F {
        let key = (self.view.anchor, self.view.caret, self.view.mode);
        if let Some((k, f)) = self.view.format_cache.flags {
            if k == key {
                return f;
            }
        }
        let f = self.format_flags_at(self.sel());
        self.view.format_cache.flags = Some((key, f));
        f
    }

    /// The top-level block holding `p` (Document range), and its kind, from
    /// the block index in every View Mode.
    ///
    /// A caret in the indentation before a block, or just after the
    /// Document's last character, still belongs to it.
    pub(crate) fn block_around(&mut self, p: usize) -> Option<(std::ops::Range<usize>, BlockKind)> {
        let line = self.buffer.line_of(p);
        let line_end = self.buffer.line_end(line);
        self.block_index();
        let (idx, buffer) = (self.live.blocks(), &self.buffer);
        // Read only when the block index has no block at `p` itself.
        let indent_end = || {
            buffer.line_start(line)
                + buffer
                    .line_text(line)
                    .bytes()
                    .take_while(|&b| b == b' ' || b == b'\t')
                    .count()
        };
        let ends_line = || {
            p.checked_sub(1)
                .and_then(|q| buffer.slice(q..p))
                .is_some_and(|c| c == "\n" || c == "\r")
        };
        let b = idx
            .block_at(p)
            .or_else(|| {
                // Just after a block's last character, unless that is a
                // line break: then `p` is on the line after it.
                p.checked_sub(1)
                    .and_then(|q| idx.block_at(q))
                    .filter(|b| b.range.end == p && !ends_line())
            })
            .or_else(|| {
                // In the indentation before a block that starts later on
                // this line.
                let indent_end = indent_end();
                (p <= indent_end)
                    .then(|| idx.block_at(indent_end))
                    .flatten()
                    .filter(|b| b.range.start <= line_end.max(indent_end))
            })?;
        Some((b.range.clone(), b.kind))
    }

    /// The run of non-blank lines around `p`, up to `NEAR_LINES` each way.
    fn lines_near(&self, p: usize) -> std::ops::Range<usize> {
        let line = self.buffer.line_of(p);
        let blank = |l: usize| self.buffer.line_text(l).trim().is_empty();
        let first = (line.saturating_sub(NEAR_LINES)..line)
            .rev()
            .take_while(|&l| !blank(l))
            .last()
            .unwrap_or(line);
        let last = (line + 1..self.buffer.len_lines().min(line + 1 + NEAR_LINES))
            .take_while(|&l| !blank(l))
            .last()
            .unwrap_or(line);
        self.buffer.line_start(first)..self.buffer.line_end(last)
    }

    /// The formatting at `sel` (Document offsets), as `format_flags` gives
    /// it for the selection.
    pub(crate) fn format_flags_at(&mut self, sel: std::ops::Range<usize>) -> F {
        let Some((range, kind)) = self.block_around(sel.start) else {
            return F::NONE;
        };
        // The block index already knows these blocks hold no formatting.
        match kind {
            // Front Matter is raw text, like code.
            BlockKind::CodeBlock | BlockKind::FrontMatter(_) => return F::CODE_BLOCK,
            BlockKind::Rule | BlockKind::Html | BlockKind::MathBlock => return F::NONE,
            _ => {}
        }
        // An indented code block's range begins after its indent.
        let mut from = self.buffer.line_start(self.buffer.line_of(range.start));
        let mut range = range;
        let mode = self.view.mode;
        if mode == ViewMode::Source && range.len() > LARGE_BLOCK {
            let near = self.lines_near(sel.start);
            from = from.max(near.start);
            range.end = range.end.min(near.end);
        }
        let cached = self
            .view
            .format_cache
            .block
            .as_ref()
            .filter(|(m, f)| *m == mode && f.range() == (from..range.end));
        if let Some((_, f)) = cached {
            return f.at(sel);
        }
        let Some(f) = self
            .buffer
            .slice(from..range.end)
            .and_then(|t| BlockFormat::parse(&t, from))
        else {
            return F::NONE;
        };
        let flags = f.at(sel);
        self.view.format_cache.block = Some((mode, f));
        flags
    }
}

/// Imports by name: the `gpui_kit::*` this file takes from `ribbon.rs` would
/// shadow `#[test]`.
#[cfg(test)]
#[allow(clippy::string_slice)]
mod round_trip {
    use super::plan;
    use markaround_syntax::commands::Command;
    use markaround_text::Buffer;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(2000)
        ))]
        /// A command through the Buffer changes only bytes inside its
        /// replaced range, keeps the BOM and line breaks, and undo gives
        /// back the file byte for byte (ADR-0002).
        #[test]
        fn commands_round_trip_through_the_buffer(
            parts in prop::collection::vec(prop::sample::select(vec![
                "word", " ", "é", "\n", "\r\n", "- ", "1. ", "> ", "## ", "**", "`", "[ ] ",
            ]), 0..20),
            bom in any::<bool>(),
            whole in any::<bool>(),
            a in 0usize..120, b in 0usize..120,
            cmd in prop::sample::select(vec![
                Command::Bold, Command::Italic, Command::Strikethrough, Command::InlineCode,
                Command::ClearFormatting, Command::Heading(0), Command::Heading(2),
                Command::Blockquote, Command::BulletedList, Command::NumberedList,
                Command::TaskList, Command::Indent, Command::Outdent,
            ]),
        ) {
            let mut bytes = if bom { b"\xEF\xBB\xBF".to_vec() } else { vec![] };
            bytes.extend_from_slice(parts.concat().as_bytes());
            let mut buf = Buffer::open(&bytes).unwrap();
            let snap = |o: usize| {
                let mut o = o.min(buf.len_bytes());
                while !buf.is_caret_boundary(o) {
                    o -= 1;
                }
                o
            };
            let (anchor, caret) = (snap(a), snap(b));
            // With and without a block context widening the region.
            let context = whole.then(|| 0..buf.len_bytes());
            let Some((range, with, na, nc)) = plan(&buf, cmd, anchor, caret, context) else {
                return Ok(());
            };
            let old = buf.text();
            buf.replace(range.clone(), &with).unwrap();
            buf.commit_group();
            let new = buf.text();
            prop_assert_eq!(&old[..range.start], &new[..range.start]);
            prop_assert_eq!(&old[range.end..], &new[range.start + with.len()..]);
            prop_assert_eq!(new.matches('\n').count(), old.matches('\n').count());
            prop_assert_eq!(new.matches("\r\n").count(), old.matches("\r\n").count());
            prop_assert_eq!(buf.has_bom(), bom);
            prop_assert!(buf.is_caret_boundary(na) && buf.is_caret_boundary(nc));
            buf.undo();
            prop_assert_eq!(buf.save_bytes(), bytes);
            prop_assert!(!buf.is_dirty());
        }
    }
}
