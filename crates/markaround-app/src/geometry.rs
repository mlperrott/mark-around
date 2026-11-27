//! Vertical layout: every line is `line_h` tall except a few of their own
//! height (Live Preview headings, taller; a rendered table's delimiter row,
//! shorter). Lookups are O(log n) in the number of such lines, so a
//! 50,000-line Document costs nothing extra to scroll.

#[derive(Debug, Clone, Default)]
pub(crate) struct Geometry {
    line_h: f32,
    /// Lines not `line_h` tall, sorted, with their heights.
    tall: Vec<(usize, f32)>,
    /// `extra[k]`: total extra height (negative for a short line) of the
    /// first `k` such lines.
    extra: Vec<f32>,
}

impl Geometry {
    /// `tall` need not be sorted; heights equal to `line_h`, and heights
    /// that are not positive (no line may vanish), are ignored.
    pub(crate) fn new(line_h: f32, mut tall: Vec<(usize, f32)>) -> Self {
        tall.retain(|&(_, h)| h > 0.0 && h != line_h);
        tall.sort_by_key(|&(l, _)| l);
        tall.dedup_by_key(|&mut (l, _)| l);
        let mut extra = Vec::with_capacity(tall.len() + 1);
        let mut sum = 0.0;
        extra.push(0.0);
        for &(_, h) in &tall {
            sum += h - line_h;
            extra.push(sum);
        }
        Self {
            line_h,
            tall,
            extra,
        }
    }

    pub(crate) fn uniform(line_h: f32) -> Self {
        Self::new(line_h, vec![])
    }

    /// Top of `line`, from the top of the first line.
    pub(crate) fn y_of(&self, line: usize) -> f32 {
        let k = self.tall.partition_point(|&(l, _)| l < line);
        line as f32 * self.line_h + self.extra.get(k).copied().unwrap_or(0.0)
    }

    pub(crate) fn height(&self, line: usize) -> f32 {
        match self.tall.binary_search_by_key(&line, |&(l, _)| l) {
            Ok(i) => self.tall[i].1,
            Err(_) => self.line_h,
        }
    }

    /// The line containing `y`, clamped to `0..n_lines`.
    pub(crate) fn line_at(&self, y: f32, n_lines: usize) -> usize {
        if n_lines == 0 || y <= 0.0 {
            return 0;
        }
        // The last line whose top is at or above y.
        let (mut lo, mut hi) = (0, n_lines);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if self.y_of(mid) <= y {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let g = Geometry::new(
            20.0,
            vec![(5, 50.0), (1, 30.0), (3, 10.0), (7, 0.0), (8, -4.0)],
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
}
