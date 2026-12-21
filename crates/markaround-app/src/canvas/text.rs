//! Drawing a line outside grid tables: its text, what is marked in it, and
//! the image or Diagram under it.

use super::*;

const QUOTE_BAR_W: f32 = 3.0;
const CHECKBOX: f32 = 13.0;
/// The stub that shows a selected line break.
const BREAK_W: f32 = 6.0;
/// How strongly the tint over a Diagram holding a match or a selection, and
/// over one holding the current match, covers it.
pub(super) const DIAGRAM_TINT_ALPHA: f32 = 0.3;
pub(super) const DIAGRAM_CURRENT_ALPHA: f32 = 0.55;

/// A line outside grid tables, as placed for this frame.
pub(super) struct TextLine<'a> {
    pub(super) view: &'a LineView,
    rows: &'a Rows,
    /// Its text, without the line break.
    start: usize,
    end: usize,
    /// Where its text starts, and the height of each of its rows.
    pub(super) origin: Point<Pixels>,
    pub(super) row_h: Pixels,
    /// How far its text is scrolled left of `origin`, in a code block
    /// scrolled sideways.
    pub(super) shift: Pixels,
}

impl TextLine<'_> {
    /// The display offset of `o`, kept within the line.
    fn disp(&self, o: usize) -> usize {
        self.view
            .disp_of(o.clamp(self.start, self.end) - self.start)
    }

    /// The display offset a range ending at `o` ends at.
    fn disp_end(&self, o: usize) -> usize {
        self.view
            .disp_end(o.clamp(self.start, self.end) - self.start)
    }

    /// Where offset `o` is: its x, and its row's top.
    fn at(&self, o: usize) -> Point<Pixels> {
        let (r, x) = self.rows.position(self.disp(o));
        point(self.text_x() + x, self.row_top(r))
    }

    /// Where its text starts as drawn: scrolled.
    fn text_x(&self) -> Pixels {
        self.origin.x - self.shift
    }

    /// Where its text ends.
    pub(super) fn line_end(&self) -> Point<Pixels> {
        self.at(self.end)
    }

    fn row_top(&self, row: usize) -> Pixels {
        self.origin.y + self.row_h * row as f32
    }

    /// The part of each row inside `r`: (row, from x, to x), from `origin`.
    fn spans(&self, r: &Range<usize>) -> Vec<(usize, Pixels, Pixels)> {
        self.rows.spans(self.disp(r.start), self.disp_end(r.end))
    }

    /// The box of one of those.
    fn span_box(&self, (row, x0, x1): (usize, Pixels, Pixels)) -> Bounds<Pixels> {
        let (x, y) = (self.text_x(), self.row_top(row));
        Bounds::from_corners(
            point(x + x0.min(x1), y),
            point(x + x0.max(x1), y + self.row_h),
        )
    }
}

impl Drawing {
    /// Draw `line`, shaped as `rows`.
    pub(super) fn text_line(
        &mut self,
        e: &mut Editor,
        s: &FrameView,
        line: usize,
        view: LineView,
        rows: Rows,
        window: &Window,
    ) {
        let (h, row_h) = (px(s.geometry.height(line)), px(s.geometry.row_h(line)));
        let indent = indent(&view, window);
        let origin = point(s.text_left + indent, s.top(line));
        let width = rows.width();
        // A line that doesn't wrap is cut off: in a code block, at its
        // edges, as it is scrolled sideways; else short of the scrollbar.
        let wrap = e.wrap_width(line, &view, window);
        let side = if rows.count() == 1 && wrap.is_none() {
            self.code_side(e, s, line, &view, width, origin, row_h, window)
                .map(|c| (c.scroll_x, c.left, c.right))
        } else {
            None
        };
        let l = TextLine {
            view: &view,
            rows: &rows,
            start: e.buffer.line_start(line),
            end: e.buffer.line_end(line),
            origin,
            row_h,
            shift: side.map_or(px(0.), |c| c.0),
        };
        // A block image's line: a row of text, then the image.
        let image = e.block_image_at(line);
        // As is a Diagram's, then its picture and error.
        let look = s
            .looks
            .get(s.looks.partition_point(|d| d.lines.end <= line))
            .filter(|d| d.line() == line && d.under() > 0.0);
        // A Diagram's last line, its source shown, may wrap: its picture
        // goes under all its rows.
        let text_h = if look.is_some() {
            row_h * rows.count().max(1) as f32
        } else if image.is_some() {
            row_h
        } else {
            h
        };
        let block_h = if look.is_some() { h } else { text_h };

        self.code_row(s, &l, block_h, window);
        block_quads(&l, s.text_left, s.col_right, block_h, &mut self.layers);
        let cut = match side {
            Some((_, left, right)) => Some((left, right)),
            None => (rows.count() == 1 && wrap.is_none()).then_some((
                s.bounds.left(),
                if view.code_block {
                    s.col_right
                } else {
                    s.cut_right
                },
            )),
        };
        let marks_from = self.layers.quads.len();
        self.text_marks(s, &l);
        if let Some((left, right)) = cut {
            clip_left(&mut self.layers.quads[marks_from..], left);
            clip_right(&mut self.layers.quads[marks_from..], right);
        }
        self.text_carets(s, &l, e.view.caret, cut);

        let text_right = l.text_x() + width;
        let right = cut.map_or(text_right, |c| text_right.min(c.1));
        // Not a code line scrolled out of view.
        if width > px(0.) && right > s.text_left {
            self.content.push(Bounds::from_corners(
                point(s.text_left, origin.y),
                point(right, origin.y + text_h),
            ));
        }
        if let Some((left, right)) = cut {
            let bg = if view.code_block {
                pal().code_block_bg
            } else {
                pal().background
            };
            if text_right > right {
                self.layers.over.push(cut_fade(right, origin.y, row_h, bg));
            }
            // Text scrolled past the box's left edge, not just into its
            // padding: never over a header row's badge, which stays.
            if width > px(0.) && l.text_x() < left {
                self.layers
                    .over
                    .push(cut_fade_left(left, origin.y, row_h, bg));
            }
        }
        let row_at = |r: usize| point(l.text_x(), l.row_top(r));
        paint_math(
            &view.maths,
            &rows,
            0,
            row_at,
            row_h,
            cut,
            window,
            &mut self.layers,
        );
        for (i, x, row) in rows.iter() {
            let p = point(l.text_x() + x, l.row_top(i));
            self.layers.lines.push((p, row_h, row.clone(), cut));
        }

        if let Some(b) = &image {
            let at = point(origin.x, origin.y + row_h + px(crate::images::GAP));
            let blocked = block_image(e, b, at, window, &mut self.layers);
            self.remote_buttons.extend(blocked);
        }
        if let Some(d) = look {
            let at = Bounds::from_corners(
                point(
                    origin.x - px(CODE_INSET),
                    origin.y + if d.over() { px(0.) } else { text_h },
                ),
                point(s.col_right, origin.y + h),
            );
            let tint = s.diagram_tint(e, d);
            let bottom = s.bounds.bottom();
            let wide = paint_diagram(e, d, at, origin.x, bottom, tint, window, &mut self.layers);
            self.wides.extend(wide);
            self.diagrams.push(DiagramBox {
                lines: d.lines.clone(),
                hidden: d.hidden,
                bounds: at,
            });
        }
        self.lines.push(PaintedLine {
            line,
            rows,
            row_h,
            view,
            wrap,
            indent,
            cells: vec![],
            shows: px(0.),
            side: side.map(|(x, _, right)| (x, right - origin.x)),
        });
    }

    /// What is marked in `l`, as it is drawn: Find matches and Agent Edit
    /// tints, under the selection, and the IME composition.
    fn text_marks(&mut self, s: &FrameView, l: &TextLine) {
        let quads = &mut self.layers.quads;
        for ((r, tint), fades) in s.marks(l.start, l.end, false) {
            for span in l.spans(r) {
                let q = l.span_box(span);
                self.tint_shown |= fades && tint_shows(&q, &s.bounds);
                quads.push(fill(q, *tint));
            }
        }
        // The part of each row inside the selection, plus a stub when the
        // line break itself is selected.
        let sel = &s.sel;
        if sel.start < sel.end && sel.start <= l.end && sel.end > l.start {
            let mut spans = l.spans(sel);
            if let Some((_, _, x1)) = spans.last_mut().filter(|_| sel.end > l.end) {
                *x1 += px(BREAK_W);
            }
            for span in spans {
                quads.push(fill(l.span_box(span), pal().selection));
            }
        }
        // The composition is underlined.
        let marked = s.marked.as_ref();
        if let Some(m) = marked.filter(|m| m.start < l.end && m.end > l.start) {
            for (r, a, b) in l.spans(m) {
                quads.push(underline(l.text_x() + a, l.text_x() + b, l.row_top(r + 1)));
            }
        }
    }

    /// The caret, and where dragged files would go, if they are on `l` and
    /// not cut off by `cut`.
    fn text_carets(
        &mut self,
        s: &FrameView,
        l: &TextLine,
        caret: usize,
        cut: Option<(Pixels, Pixels)>,
    ) {
        let shows = |o: usize| cut.is_none_or(|(a, b)| (a..=b).contains(&l.at(o).x));
        let on = |o: usize| l.start <= o && o <= l.end && shows(o);
        if s.show_caret && on(caret) {
            self.layers.caret = Some(caret_quad(l.at(caret), l.row_h));
        }
        if let Some(o) = s.drop_hint.filter(|&o| on(o)) {
            self.layers.drop_caret = Some(drop_caret_quad(l.at(o), l.row_h));
        }
    }
}

impl FrameView {
    /// The tint over the picture of Diagram `d` for what is marked in its
    /// source, when that does not show marks itself.
    fn diagram_tint(&self, e: &Editor, d: &crate::diagrams::DiagramLook) -> Option<Hsla> {
        if !d.hidden {
            return None;
        }
        let start = e.buffer.line_start(d.lines.start);
        let end = e.buffer.line_end(d.lines.end - 1);
        let over = |r: &Range<usize>| r.start < end && start < r.end;
        let current: Hsla = pal().find_current.into();
        let mut found = self.finds.iter().filter(|f| over(&f.0)).peekable();
        if let Some(&&(_, first)) = found.peek() {
            return Some(if found.any(|(_, c)| *c == current) {
                current.opacity(DIAGRAM_CURRENT_ALPHA)
            } else {
                first.opacity(DIAGRAM_TINT_ALPHA)
            });
        }
        let accent: Hsla = pal().accent.into();
        (!self.sel.is_empty() && over(&self.sel)).then(|| accent.opacity(DIAGRAM_TINT_ALPHA))
    }
}

/// Quote bars, a rule, and task checkboxes for line `l`, drawn `h` tall; the
/// text column runs from `left` to `right`.
fn block_quads(l: &TextLine, left: Pixels, right: Pixels, h: Pixels, layers: &mut Layers) {
    let &TextLine {
        view,
        rows,
        origin,
        row_h,
        ..
    } = l;
    for (i, kind) in view.quotes.iter().enumerate() {
        let x = left + px(QUOTE_STEP * i as f32);
        layers.quads.push(fill(
            Bounds::new(point(x, origin.y), size(px(QUOTE_BAR_W), h)),
            kind.map_or(pal().quote_bar, alert_color),
        ));
    }
    if view.rule && right > origin.x {
        let y = origin.y + h / 2. - px(1.);
        layers.quads.push(fill(
            Bounds::from_corners(point(origin.x, y), point(right, y + px(2.))),
            pal().rule,
        ));
    }
    for t in &view.tasks {
        let ((r, x0), (_, x1)) = (rows.position(t.disp.start), rows.position(t.disp.end));
        let side = px(CHECKBOX);
        let y = origin.y + row_h * r as f32;
        let at = point(origin.x + (x0 + x1 - side) / 2., y + (row_h - side) / 2.);
        let b = Bounds::new(at, size(side, side));
        layers.quads.push(if t.checked {
            quad(
                b,
                px(3.),
                pal().link,
                px(0.),
                pal().link,
                BorderStyle::Solid,
            )
        } else {
            quad(
                b,
                px(3.),
                pal().background,
                px(1.),
                pal().checkbox_border,
                BorderStyle::Solid,
            )
        });
        if t.checked {
            let mut p = PathBuilder::stroke(px(1.8));
            let s = f32::from(side);
            let pt = |fx: f32, fy: f32| point(at.x + px(s * fx), at.y + px(s * fy));
            p.move_to(pt(0.25, 0.52));
            p.line_to(pt(0.43, 0.70));
            p.line_to(pt(0.76, 0.32));
            if let Ok(path) = p.build() {
                layers.checks.push(path);
            }
        }
    }
}
