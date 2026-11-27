//! The platform text-input handler: all typed text, including IME
//! composition, reaches the buffer through here. Platforms count in UTF-16
//! code units; the buffer counts in bytes, so every range is converted at
//! this boundary.

use crate::{Editor, FONT_FAMILY, FONT_SIZE, LINE_H, PAD};
use gpui_kit::*;
use std::ops::Range;

impl Editor {
    fn to_bytes(&self, r: &Range<usize>) -> Range<usize> {
        let (a, b) = (
            self.buffer.utf16_to_byte(r.start),
            self.buffer.utf16_to_byte(r.end),
        );
        a.min(b)..a.max(b)
    }

    fn to_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.buffer.byte_to_utf16(r.start)..self.buffer.byte_to_utf16(r.end)
    }

    /// The range an input event replaces: the one given, else the
    /// composition, else the selection.
    fn input_target(&self, range_utf16: Option<Range<usize>>) -> Range<usize> {
        range_utf16
            .map(|r| self.to_bytes(&r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.sel())
    }

    /// Window-space bounds of the character at byte `offset`. Shapes the
    /// line afresh, because the painted layout is dropped on every edit and
    /// the IME asks for bounds straight after one.
    fn char_bounds(&self, offset: usize, origin: Point<Pixels>, window: &Window) -> Bounds<Pixels> {
        let line = self.buffer.line_of(offset);
        let text = self.buffer.line_text(line);
        let col = (offset - self.buffer.line_start(line)).min(text.len());
        let x = if text.is_empty() {
            px(0.)
        } else {
            let run = [TextRun {
                len: text.len(),
                font: font(FONT_FAMILY),
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }];
            window
                .text_system()
                .shape_line(text.into(), px(FONT_SIZE), &run, None)
                .x_for_index(col)
        };
        let y = px(PAD + line as f32 * LINE_H) - self.scroll_y;
        Bounds::new(
            point(origin.x + px(PAD) + x, origin.y + y),
            size(px(2.0), px(LINE_H)),
        )
    }
}

impl EntityInputHandler for Editor {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let r = self.to_bytes(&range_utf16);
        *adjusted_range = Some(self.to_utf16(&r));
        self.buffer.slice(r)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.to_utf16(&self.sel()),
            reversed: self.caret < self.anchor,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.to_utf16(r))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Keys like Enter and Tab are handled in `on_key`; never insert raw
        // control characters that slip through from a platform.
        if text.chars().any(char::is_control) {
            return;
        }
        let r = self.input_target(range_utf16);
        let boundary = text.chars().any(char::is_whitespace);
        if self.replace_range(r, text, boundary) {
            cx.notify();
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let r = self.input_target(range_utf16);
        let start = r.start;
        if !self.replace_range(r, new_text, false) {
            return;
        }
        if !new_text.is_empty() {
            self.marked = Some(start..start + new_text.len());
        }
        // The IME's selection is in UTF-16 units relative to the new text.
        if let Some(sel) = new_selected_range {
            let to_byte = |u: usize| {
                let mut units = 0;
                for (i, c) in new_text.char_indices() {
                    if units >= u {
                        return i;
                    }
                    units += c.len_utf16();
                }
                new_text.len()
            };
            self.anchor = start + to_byte(sel.start);
            self.caret = start + to_byte(sel.end);
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let r = self.to_bytes(&range_utf16);
        Some(self.char_bounds(r.start, element_bounds.origin, window))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let o = self.offset_at_point(point)?;
        Some(self.buffer.byte_to_utf16(o))
    }
}
