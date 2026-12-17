//! Vertical layout: each line is one or more rows of text (soft wrapping,
//! `wrap.rs`), each row as tall as the line's text (Live Preview headings
//! are taller, a rendered table's delimiter row shorter), plus any block
//! image under it.
//!
//! Heights are kept in a Fenwick tree (a sum tree over lines), so finding
//! a line's top, or the line at a y, is O(log n), and so is changing one
//! line's row count once it has been shaped. Lines not shaped yet carry an
//! estimate (`Editor::estimate` in `live/geometry.rs`); painting measures
//! the visible ones and corrects them here. Lines past the end of the tree
//! are one row of `line_h`.

/// One line's box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LineBox {
    /// The height of one row of the line's text.
    pub row_h: f32,
    /// Its rows: 1 unless it wraps; 0 only for [`LineBox::HIDDEN`].
    pub rows: u32,
    /// Height under its text (a block image).
    pub extra: f32,
}

impl LineBox {
    /// A line that takes no height: one of a Diagram drawn in place of its
    /// source (`diagrams.rs`), whose header row stands for it.
    pub(crate) const HIDDEN: Self = Self {
        row_h: 0.0,
        rows: 0,
        extra: 0.0,
    };

    pub(crate) fn plain(row_h: f32) -> Self {
        Self {
            row_h,
            rows: 1,
            extra: 0.0,
        }
    }

    fn height(&self) -> f32 {
        self.row_h * self.rows.max(1) as f32 + self.extra
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Geometry {
    line_h: f32,
    boxes: Vec<LineBox>,
    /// Fenwick tree over the boxes' heights (1-based).
    tree: Vec<f64>,
}

impl Geometry {
    /// `n` lines, line `l`'s box `f(l)`. A box whose height is not positive
    /// is taken as one row of `line_h`: no line may vanish, unless it is
    /// [`LineBox::HIDDEN`] on purpose.
    pub(crate) fn new(line_h: f32, n: usize, mut f: impl FnMut(usize) -> LineBox) -> Self {
        let boxes: Vec<LineBox> = (0..n)
            .map(|l| {
                let b = f(l);
                if b == LineBox::HIDDEN || b.height() > 0.0 && b.row_h > 0.0 {
                    b
                } else {
                    LineBox::plain(line_h)
                }
            })
            .collect();
        // Linear-time Fenwick construction.
        let mut tree = vec![0.0f64; n + 1];
        for (i, b) in boxes.iter().enumerate() {
            tree[i + 1] += f64::from(b.height());
            let parent = (i + 1) + (i + 1).isolate_lowest_one();
            if parent <= n {
                tree[parent] += tree[i + 1];
            }
        }
        Self {
            line_h,
            boxes,
            tree,
        }
    }

    pub(crate) fn uniform(line_h: f32) -> Self {
        Self::new(line_h, 0, |_| LineBox::plain(line_h))
    }

    fn get(&self, line: usize) -> LineBox {
        self.boxes
            .get(line)
            .copied()
            .unwrap_or(LineBox::plain(self.line_h))
    }

    /// Top of `line`, from the top of the first line.
    pub(crate) fn y_of(&self, line: usize) -> f32 {
        let n = self.boxes.len();
        let k = line.min(n);
        let mut sum = 0.0f64;
        let mut i = k;
        while i > 0 {
            sum += self.tree[i];
            i &= i - 1;
        }
        (sum + (line - k) as f64 * f64::from(self.line_h)) as f32
    }

    pub(crate) fn height(&self, line: usize) -> f32 {
        self.get(line).height()
    }

    /// The height of one row of `line`'s text.
    pub(crate) fn row_h(&self, line: usize) -> f32 {
        self.get(line).row_h
    }

    pub(crate) fn rows(&self, line: usize) -> usize {
        self.get(line).rows.max(1) as usize
    }

    /// `line` takes no height: it is not drawn.
    pub(crate) fn hidden(&self, line: usize) -> bool {
        self.boxes.get(line) == Some(&LineBox::HIDDEN)
    }

    /// The line `line` is drawn as: itself, or for a hidden one the line
    /// above it that stands for it.
    pub(crate) fn shown_line(&self, line: usize) -> usize {
        (0..=line).rev().find(|&l| !self.hidden(l)).unwrap_or(line)
    }

    /// Set `line`'s row count, as measured. True if it changed. A hidden
    /// line stays hidden.
    pub(crate) fn set_rows(&mut self, line: usize, rows: usize) -> bool {
        let Some(b) = self.boxes.get_mut(line) else {
            return false;
        };
        let rows = rows.max(1) as u32;
        if b.rows == rows || *b == LineBox::HIDDEN {
            return false;
        }
        let before = b.height();
        b.rows = rows;
        let delta = f64::from(b.height() - before);
        let mut i = line + 1;
        while i < self.tree.len() {
            self.tree[i] += delta;
            i += i.isolate_lowest_one();
        }
        true
    }

    /// The line containing `y`, clamped to `0..n_lines`. Never a hidden
    /// line, but for the last one when `y` is past the end.
    pub(crate) fn line_at(&self, y: f32, n_lines: usize) -> usize {
        if n_lines == 0 || y <= 0.0 {
            return 0;
        }
        // A hair of slack: `y_of` rounds to f32, and its line's top must
        // find that line, not the one before (no line is this thin).
        let y = f64::from(y) + 1e-3;
        // The last line whose top is at or above y: descend the tree for
        // the lines it holds, then step by `line_h` past its end.
        let n = self.boxes.len().min(n_lines);
        let mut pos = 0usize;
        let mut rem = y;
        let mut step = n.checked_next_power_of_two().unwrap_or(0);
        if step > n {
            step /= 2;
        }
        while step > 0 {
            let next = pos + step;
            if next <= n && self.tree[next] <= rem {
                pos = next;
                rem -= self.tree[next];
            }
            step /= 2;
        }
        if pos < n {
            return pos;
        }
        let past = (rem / f64::from(self.line_h)).floor() as usize;
        (n + past).min(n_lines - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tall(line_h: f32, n: usize, tall: &[(usize, f32)]) -> Geometry {
        Geometry::new(line_h, n, |l| {
            let h = tall.iter().find(|t| t.0 == l).map_or(line_h, |t| t.1);
            LineBox::plain(h)
        })
    }

    #[test]
    fn uniform_lines() {
        let g = Geometry::uniform(20.0);
        assert_eq!(g.y_of(3), 60.0);
        assert_eq!(g.height(3), 20.0);
        assert_eq!(g.line_at(59.0, 10), 2);
        assert_eq!(g.line_at(60.0, 10), 3);
        assert_eq!(g.line_at(1e9, 10), 9);
        assert_eq!(g.line_at(-5.0, 10), 0);
        assert_eq!(g.line_at(5.0, 0), 0);
    }

    #[test]
    fn tall_lines_shift_what_follows() {
        let g = tall(
            20.0,
            10,
            &[(5, 50.0), (1, 30.0), (3, 10.0), (7, 0.0), (8, -4.0)],
        );
        assert_eq!(g.y_of(1), 20.0);
        assert_eq!(g.y_of(2), 50.0);
        assert_eq!(g.y_of(4), 80.0);
        assert_eq!(g.y_of(5), 100.0);
        assert_eq!(g.y_of(6), 150.0);
        assert_eq!(g.height(1), 30.0);
        assert_eq!(g.height(3), 10.0);
        assert_eq!(g.height(7), 20.0, "no line vanishes");
        assert_eq!(g.line_at(49.0, 10), 1);
        assert_eq!(g.line_at(79.0, 10), 3);
        assert_eq!(g.line_at(149.0, 10), 5);
        assert_eq!(g.line_at(150.0, 10), 6);
        // Every y maps back to the line whose box contains it.
        for y in 0..400 {
            let l = g.line_at(y as f32, 10);
            assert!(g.y_of(l) <= y as f32);
            assert!(l == 9 || (y as f32) < g.y_of(l) + g.height(l));
        }
    }

    #[test]
    fn rows_multiply_a_lines_height_and_can_be_measured_later() {
        let mut g = Geometry::new(20.0, 6, |l| LineBox {
            row_h: if l == 0 { 30.0 } else { 20.0 },
            rows: if l == 2 { 3 } else { 1 },
            extra: if l == 4 { 100.0 } else { 0.0 },
        });
        assert_eq!(g.height(2), 60.0);
        assert_eq!(g.row_h(2), 20.0);
        assert_eq!(g.rows(2), 3);
        assert_eq!(g.y_of(3), 30.0 + 20.0 + 60.0);
        assert_eq!(g.height(4), 120.0);
        assert!(g.set_rows(2, 1));
        assert!(!g.set_rows(2, 1));
        assert_eq!(g.y_of(3), 70.0);
        assert_eq!(g.y_of(6), 70.0 + 20.0 + 120.0 + 20.0);
        // Past the lines it holds, lines are `line_h` tall.
        assert_eq!(g.y_of(8), g.y_of(6) + 40.0);
        assert_eq!(g.line_at(g.y_of(7) + 1.0, 9), 7);
        assert!(!g.set_rows(99, 2));
    }

    #[test]
    fn hidden_lines_take_no_height_and_are_never_hit() {
        let mut g = Geometry::new(20.0, 8, |l| match l {
            2 => LineBox {
                row_h: 20.0,
                rows: 1,
                extra: 100.0,
            },
            3..=5 => LineBox::HIDDEN,
            _ => LineBox::plain(20.0),
        });
        assert_eq!(g.y_of(3), 160.0);
        assert_eq!(g.y_of(6), 160.0);
        assert_eq!(g.height(4), 0.0);
        assert!(g.hidden(4) && !g.hidden(2) && !g.hidden(99));
        assert_eq!((g.shown_line(5), g.shown_line(6)), (2, 6));
        assert!(!g.set_rows(4, 3), "measuring doesn't bring one back");
        for y in 0..200 {
            let l = g.line_at(y as f32, 8);
            assert!(!g.hidden(l), "{y}: {l}");
        }
        assert_eq!(g.line_at(159.0, 8), 2);
        assert_eq!(g.line_at(160.0, 8), 6);
    }

    #[test]
    fn lookups_agree_with_a_plain_sum_after_updates() {
        let n = 37;
        let mut g = Geometry::new(10.0, n, |l| LineBox {
            row_h: 10.0 + (l % 3) as f32,
            rows: 1 + (l % 4) as u32,
            extra: 0.0,
        });
        for (l, r) in [(0, 5), (36, 2), (17, 1), (8, 9), (31, 3)] {
            g.set_rows(l, r);
        }
        let mut y = 0.0f32;
        for l in 0..n {
            assert!((g.y_of(l) - y).abs() < 1e-3, "line {l}");
            assert_eq!(g.line_at(y + 0.5, n), l);
            y += g.height(l);
        }
        assert_eq!(g.line_at(y + 1.0, n), n - 1);
    }
}
