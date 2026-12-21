//! A view's line geometry: each line's height, estimated until it is
//! drawn.

use super::*;
use crate::diagrams::DiagramLook;
use crate::geometry::{Geometry, LineBox};

/// Height of a rendered table's delimiter row: a rule under the header.
pub(super) const TABLE_RULE_H: f32 = 2.0;

/// What a view's geometry is built from: it is built again when any of
/// this changes. Not the text itself: typing in a line changes no key, and
/// painting measures the line again (`Geometry::set_rows`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct GeometryKey {
    rendered: bool,
    /// The tables (indices into `tables`) shown as raw text.
    raw: Range<usize>,
    /// The block image line heights.
    images: Vec<(usize, f32)>,
    /// The lines of Diagrams and of math on lines of its own, whether their source is hidden, and the height
    /// under them.
    diagrams: Vec<(Range<usize>, bool, f32)>,
    /// The lines of the top-level code blocks the view wraps.
    wrapped: Vec<Range<usize>>,
    /// `LiveState::generation`, in rendered views.
    generation: u64,
    /// `LineLens::revision`: lines came or went.
    lines: u64,
    /// The wrap width's bits.
    wrap: u32,
}

/// Average character widths, in ems, for estimating rows.
const PROSE_EM: f32 = 0.5;
const MONO_EM: f32 = 0.6;

/// Rows a line of `len` bytes is estimated to wrap to.
fn estimate_rows(len: u32, em: f32, size: f32, wrap: f32) -> u32 {
    if wrap <= 0.0 || len <= 1 {
        return 1;
    }
    let w = (len - 1) as f32 * em * size;
    ((w / wrap).ceil() as u32).max(1)
}

impl Editor {
    /// The current geometry, borrowed: for tests.
    #[cfg(test)]
    pub(crate) fn geometry(&mut self) -> &Geometry {
        self.geometry_rc();
        &self.view.geometry
    }

    /// The current geometry, shared so a painted layout can keep the one
    /// it was painted with. Built again, with estimated rows, when what it
    /// is built from changed (`GeometryKey`); rows measured since are kept
    /// until then.
    pub(crate) fn geometry_rc(&mut self) -> Rc<Geometry> {
        self.refresh_live();
        let rendered = self.view.mode.rendered();
        let (raw, images, diagrams, wrapped, generation) = if rendered {
            (
                self.raw_tables(),
                self.image_line_heights(),
                self.block_looks()
                    .iter()
                    .map(|d: &DiagramLook| (d.lines.clone(), d.hidden, d.under()))
                    .collect(),
                self.wrapped_code_lines(),
                self.live.generation,
            )
        } else {
            (0..0, vec![], vec![], vec![], 0)
        };
        let key = GeometryKey {
            rendered,
            raw,
            images,
            diagrams,
            wrapped,
            generation,
            lines: self.live.lens.revision(&self.buffer),
            wrap: self.view.column.width.to_bits(),
        };
        if self.view.geometry_key.as_ref() != Some(&key) {
            self.view.geometry = Rc::new(self.estimate(&key));
            self.view.geometry_key = Some(key);
        }
        self.view.geometry.clone()
    }

    /// A geometry for `key` with every line's rows estimated from its
    /// length: O(lines), with no shaping.
    fn estimate(&mut self, key: &GeometryKey) -> Geometry {
        let wrap = f32::from_bits(key.wrap);
        let lens = self.live.lens.get(&self.buffer);
        if !key.rendered {
            return Geometry::new(LINE_H, lens.len(), |l| LineBox {
                row_h: LINE_H,
                rows: estimate_rows(lens[l], MONO_EM, crate::FONT_SIZE, wrap),
                extra: 0.0,
            });
        }
        // Lines of their own: one row each, of these heights.
        let mut fixed: Vec<(usize, LineBox)> = vec![];
        // First: of two boxes for a line, the first counts.
        for (lines, hidden, under) in &key.diagrams {
            let at = if *hidden { lines.start } else { lines.end - 1 };
            fixed.extend(lines.clone().map(|l| {
                let b = match (l == at, *hidden) {
                    (true, _) => LineBox {
                        row_h: LINE_H,
                        rows: 1,
                        extra: *under,
                    },
                    (false, true) => LineBox::HIDDEN,
                    (false, false) => LineBox::plain(LINE_H),
                };
                (l, b)
            }));
        }
        for (i, t) in self.live.tables.iter().enumerate() {
            let grid = t.model.is_some() && !key.raw.contains(&i);
            for l in t.lines.clone() {
                let i = l - t.lines.start;
                let b = match t.model.as_ref().filter(|_| grid) {
                    Some(_) if i == 1 => LineBox::plain(TABLE_RULE_H),
                    // Columns share the width by what they hold, so a
                    // row's cells wrap about as its whole text would.
                    Some(m) => {
                        let cells = m.lines.get(i).map_or(&[][..], |l| &l.cells);
                        let len: usize = cells.iter().flatten().map(|c| c.len()).sum();
                        let n = m.aligns.len() as f32;
                        // A table with no room to wrap in scrolls instead.
                        let room = (wrap - 2.0 * crate::canvas::CELL_PAD * n)
                            .max(crate::canvas::MIN_CELL_W * n);
                        LineBox {
                            row_h: LINE_H,
                            rows: estimate_rows(len as u32 + 1, PROSE_EM, crate::FONT_SIZE, room),
                            extra: 0.0,
                        }
                    }
                    None => LineBox::plain(LINE_H),
                };
                fixed.push((l, b));
            }
        }
        // Code doesn't wrap, unless the view wraps its block.
        for r in &self.live.code_lines {
            let wraps = key
                .wrapped
                .binary_search_by_key(&r.start, |w| w.start)
                .is_ok();
            fixed.extend(r.clone().map(|l| {
                let rows = if wraps {
                    estimate_rows(lens[l], MONO_EM, crate::FONT_SIZE, wrap)
                } else {
                    1
                };
                (
                    l,
                    LineBox {
                        row_h: LINE_H,
                        rows,
                        extra: 0.0,
                    },
                )
            }));
        }
        for &(l, h) in &key.images {
            fixed.push((
                l,
                LineBox {
                    row_h: LINE_H,
                    rows: 1,
                    extra: (h - LINE_H).max(0.0),
                },
            ));
        }
        fixed.sort_by_key(|f| f.0);
        let sized = &self.live.sized;
        let (mut fi, mut si) = (0, 0);
        Geometry::new(LINE_H, lens.len(), |l| {
            while fi < fixed.len() && fixed[fi].0 < l {
                fi += 1;
            }
            if let Some(&(_, b)) = fixed.get(fi).filter(|f| f.0 == l) {
                return b;
            }
            while si < sized.len() && sized[si].0 < l {
                si += 1;
            }
            let row_h = sized.get(si).filter(|s| s.0 == l).map_or(LINE_H, |s| s.1);
            let size = crate::FONT_SIZE * row_h / LINE_H;
            LineBox {
                row_h,
                rows: estimate_rows(lens[l], PROSE_EM, size, wrap),
                extra: 0.0,
            }
        })
    }
}
