//! Math: `$…$` in a line and `$$…$$` on lines of its own, drawn in Live
//! Preview and Reading Mode (PRD 4.3, ADR-0006).
//!
//! - **In a line** ([`Editor::math_in`]). Away from the caret, and always in
//!   Reading Mode, the picture stands in the text for the source, dollars
//!   included: one character as wide as the picture (`preview.rs`,
//!   `canvas/shape.rs`), which the caret, selections and wrapping treat as
//!   any other. It is never taller than its row. With the caret or a
//!   selection in it, its source shows.
//! - **On lines of its own** ([`Editor::math_looks`]). As a Diagram: the
//!   picture replaces the lines, and stands under them while the caret is
//!   there. It has no header row.
//! - **What cannot be drawn** shows as its source, and on lines of its own
//!   with the reason under it.
//! - **When it is drawn** ([`MathStore::get`]). At once, when it is first
//!   shown: a formula takes about a millisecond. A frame waits only so long
//!   in all; what is not done by then shows as its source until it is.
//!
//! Nothing here changes the Text (ADR-0002).

use crate::appearance::Appearance;
use crate::diagrams::{shown_size, DiagramLook};
use crate::live::ViewMode;
use crate::preview::Cursor;
use crate::{Editor, FONT_SIZE, LINE_H};
use gpui_kit::{App, AsyncApp, BackgroundExecutor, ForegroundExecutor, Global, RenderImage};
use markaround_math::{Drawing, Look, Rgb};
use markaround_syntax::decorate::{Decorations, Math, Style};
use markaround_text::Buffer;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How much larger than the text around it math is set, as KaTeX and
/// MathJax do: its letters are small for their size.
const SIZE: f32 = FONT_SIZE * 1.15;
/// How long drawing math may hold up the UI thread, in all, within
/// [`WINDOW`]. What takes longer is waited for in the background.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 30_000 } else { 60 });
const WINDOW: Duration = Duration::from_secs(1);
/// How often math being drawn in the background is looked at.
const POLL: Duration = Duration::from_millis(20);
/// Pictures kept, at most, in number and bytes, but never dropping any used
/// this recently.
const MAX_SLOTS: usize = 4096;
const PIXELS_CAP: usize = 16 * 1024 * 1024;
const IN_USE: Duration = Duration::from_secs(2);
/// Room without end.
const ANY: f32 = 1e6;
/// The text column's width, as math too wide for it is shrunk to, is a
/// multiple of this.
const ROOM_STEP: f32 = 16.0;

/// Drawn math. Lengths are in logical pixels, as `markaround_math::Math`.
pub(crate) struct Picture {
    /// Which picture it is: no two drawings share one.
    id: u64,
    pub(crate) width: f32,
    pub(crate) ascent: f32,
    pub(crate) descent: f32,
    pub(crate) pad: f32,
    pub(crate) image: Arc<RenderImage>,
}

impl PartialEq for Picture {
    fn eq(&self, o: &Self) -> bool {
        self.id == o.id
    }
}
impl Eq for Picture {}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Picture({}, {} wide)", self.id, self.width)
    }
}

/// Math's result: its picture, or why it has none.
pub(crate) type Drawn = Result<Rc<Picture>, Rc<str>>;

/// Math as a line shows it now, in place of its source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Spot {
    /// The math, in document offsets, dollars included.
    pub(crate) range: Range<usize>,
    /// Drawn where it starts. None: the picture is drawn by itself, and
    /// the source only hidden.
    pub(crate) picture: Option<Rc<Picture>>,
}

/// What a picture depends on.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    source: Arc<str>,
    display: bool,
    appearance: bool,
    /// Its size, room and scale, as bits.
    size: u32,
    room: (u32, u32),
    scale: u32,
}

enum State {
    Drawing,
    Done(Drawn),
}

struct Slot {
    state: State,
    bytes: usize,
    used: Instant,
}

#[derive(Default)]
struct Inner {
    slots: HashMap<Key, Slot>,
    bytes: usize,
    next: u64,
    /// How long drawing has held up the UI thread since when.
    waited: Duration,
    since: Option<Instant>,
    /// When nothing could be forgotten, as all was in use: not looked at
    /// again until something may no longer be.
    all_in_use: Option<Instant>,
}

/// Every Document's drawn math.
pub(crate) struct MathStore {
    inner: RefCell<Inner>,
    /// Counts math finished in the background: widths measured before it
    /// are out of date.
    late: Cell<u64>,
    /// The windows will be drawn again, to start math there was no thread
    /// for.
    retrying: Cell<bool>,
    patience: Cell<Duration>,
    bg: BackgroundExecutor,
    fg: ForegroundExecutor,
    app: AsyncApp,
    /// Pictures drawn (for tests of the cache).
    #[cfg(test)]
    runs: Cell<usize>,
    /// While set, no drawing is seen to be done, however fast it was: so
    /// tests of slow math don't race its thread.
    #[cfg(test)]
    held: Rc<Cell<bool>>,
}

struct StoreGlobal(Rc<MathStore>);
impl Global for StoreGlobal {}

impl MathStore {
    /// The app's store, made on first use.
    pub(crate) fn global(cx: &mut App) -> Rc<MathStore> {
        if let Some(g) = cx.try_global::<StoreGlobal>() {
            return g.0.clone();
        }
        let store = Rc::new(MathStore {
            inner: RefCell::default(),
            late: Cell::new(0),
            retrying: Cell::new(false),
            patience: Cell::new(PATIENCE),
            bg: cx.background_executor().clone(),
            fg: cx.foreground_executor().clone(),
            app: cx.to_async(),
            #[cfg(test)]
            runs: Default::default(),
            #[cfg(test)]
            held: Default::default(),
        });
        cx.set_global(StoreGlobal(store.clone()));
        store
    }

    /// `source` drawn with `size` pixels to the em in `room` (width,
    /// height), for a display of `scale`. None while it is being drawn; the
    /// windows are drawn again once it is.
    fn get(
        self: &Rc<Self>,
        source: &Arc<str>,
        display: bool,
        size: f32,
        room: (f32, f32),
        scale: f32,
    ) -> Option<Drawn> {
        let appearance = crate::appearance::appearance();
        let key = Key {
            source: source.clone(),
            display,
            appearance: appearance == Appearance::Dark,
            size: size.to_bits(),
            room: (room.0.to_bits(), room.1.to_bits()),
            scale: scale.to_bits(),
        };
        let now = Instant::now();
        let mut inner = self.inner.borrow_mut();
        if let Some(slot) = inner.slots.get_mut(&key) {
            slot.used = now;
            return match &slot.state {
                State::Done(d) => Some(d.clone()),
                State::Drawing => None,
            };
        }
        if inner
            .since
            .is_none_or(|s| now.saturating_duration_since(s) > WINDOW)
        {
            (inner.since, inner.waited) = (Some(now), Duration::ZERO);
        }
        let patience = self.patience.get().saturating_sub(inner.waited);
        let text = appearance.palette().text;
        let c = |x: f32| (x * 255.0).round() as u8;
        let look = Look {
            display,
            size,
            room,
            scale,
            color: Rgb(c(text.r), c(text.g), c(text.b)),
        };
        // As much math may be being drawn as may be at once: wait for a
        // place while there is patience, then try again later.
        let drawing = loop {
            if let Some(d) = markaround_math::start(source, look) {
                break d;
            }
            if now.elapsed() >= patience {
                inner.waited += now.elapsed();
                drop(inner);
                self.retry();
                return None;
            }
            std::thread::sleep(Duration::from_micros(200));
        };
        // Not looked at while held: its result can be taken only once.
        #[cfg(test)]
        let patience = if self.held.get() {
            None
        } else {
            Some(patience)
        };
        #[cfg(not(test))]
        let patience = Some(patience);
        let done = patience.and_then(|p| drawing.wait(p.saturating_sub(now.elapsed())));
        inner.waited += now.elapsed();
        if let Some(done) = done {
            drop(inner);
            return Some(self.keep(key, done));
        }
        inner.slots.insert(
            key.clone(),
            Slot {
                state: State::Drawing,
                bytes: 0,
                used: now,
            },
        );
        drop(inner);
        self.wait_for(key, drawing);
        None
    }

    /// Look at `drawing` until it is done.
    fn wait_for(self: &Rc<Self>, key: Key, drawing: Drawing) {
        let (me, bg) = (Rc::downgrade(self), self.bg.clone());
        #[cfg(test)]
        let held = self.held.clone();
        self.fg
            .spawn(async move {
                let done = loop {
                    bg.timer(POLL).await;
                    #[cfg(test)]
                    if held.get() {
                        continue;
                    }
                    if let Some(done) = drawing.wait(Duration::ZERO) {
                        break done;
                    }
                };
                let Some(me) = me.upgrade() else { return };
                // An error shows as the source it is of.
                me.keep(key, done).ok();
                me.late.set(me.late.get() + 1);
                me.app.update(|cx| cx.refresh_windows());
            })
            .detach();
    }

    /// Draw the windows again soon, once.
    fn retry(&self) {
        if self.retrying.replace(true) {
            return;
        }
        let (me, bg) = (self.app.clone(), self.bg.clone());
        self.fg
            .spawn(async move {
                bg.timer(POLL).await;
                me.update(|cx| {
                    if let Some(g) = cx.try_global::<StoreGlobal>() {
                        g.0.retrying.set(false);
                    }
                    cx.refresh_windows();
                });
            })
            .detach();
    }

    fn keep(&self, key: Key, done: Result<markaround_math::Math, String>) -> Drawn {
        #[cfg(test)]
        self.runs.set(self.runs.get() + 1);
        let mut inner = self.inner.borrow_mut();
        inner.next += 1;
        let id = inner.next;
        let mut bytes = 0;
        let drawn: Drawn = done.map_err(Rc::from).and_then(|m| {
            bytes = m.pixels.rgba.len();
            let rgba = image::RgbaImage::from_raw(m.pixels.width, m.pixels.height, m.pixels.rgba)
                .ok_or("The math could not be drawn.")?;
            Ok(Rc::new(Picture {
                id,
                width: m.width,
                ascent: m.ascent,
                descent: m.descent,
                pad: m.pad,
                image: crate::images::to_render(rgba),
            }))
        });
        let slot = Slot {
            state: State::Done(drawn.clone()),
            bytes,
            used: Instant::now(),
        };
        inner.bytes += bytes;
        inner.slots.insert(key, slot);
        let dropped = inner.make_room();
        drop(inner);
        // Give GPUI back their textures, but not while the app is updated.
        if !dropped.is_empty() {
            let app = self.app.clone();
            self.fg
                .spawn(async move {
                    app.update(|cx| {
                        for p in dropped {
                            cx.drop_image(p.image.clone(), None);
                        }
                    });
                })
                .detach();
        }
        drawn
    }
}

impl Inner {
    /// Forget what was used longest ago, but nothing just used, once there
    /// is too much; the pictures forgotten.
    fn make_room(&mut self) -> Vec<Rc<Picture>> {
        if self.slots.len() <= MAX_SLOTS && self.bytes <= PIXELS_CAP {
            return vec![];
        }
        let now = Instant::now();
        if self
            .all_in_use
            .is_some_and(|t| now.saturating_duration_since(t) < IN_USE)
        {
            return vec![];
        }
        let mut old: Vec<(Instant, Key)> = self
            .slots
            .iter()
            .filter(|(_, s)| matches!(s.state, State::Done(_)))
            .filter(|(_, s)| now.saturating_duration_since(s.used) >= IN_USE)
            .map(|(k, s)| (s.used, k.clone()))
            .collect();
        self.all_in_use = old.is_empty().then_some(now);
        old.sort_by_key(|o| o.0);
        let mut out = vec![];
        // Well under the limits, so this is not done again at once.
        for (_, k) in old {
            if self.slots.len() <= MAX_SLOTS / 2 && self.bytes <= PIXELS_CAP / 2 {
                break;
            }
            if let Some(s) = self.slots.remove(&k) {
                self.bytes -= s.bytes;
                if let State::Done(Ok(p)) = s.state {
                    out.push(p);
                }
            }
        }
        out
    }
}

/// `$$…$$` on lines of its own, as the text is now.
#[derive(Debug, Clone)]
pub(crate) struct MathBlock {
    pub(crate) lines: Range<usize>,
    source: Arc<str>,
    /// How deep in quotes it is, and in how many columns of list items.
    quotes: usize,
    columns: usize,
    /// Its size, or why it can't be drawn, once it was in view.
    known: Option<Result<(f32, f32), Rc<str>>>,
    /// The last source here that could be drawn, and its size.
    last: Option<(Arc<str>, (f32, f32))>,
}

impl MathBlock {
    /// Math `m` of a block decorated as `d`, if it has its lines to itself
    /// and says anything.
    pub(crate) fn of(m: &Math, d: &Decorations, buffer: &Buffer) -> Option<Self> {
        if !m.block || m.source.trim().is_empty() {
            return None;
        }
        let first = buffer.line_of(m.range.start);
        let last = buffer.line_of(m.range.end.saturating_sub(1).max(m.range.start));
        let before = buffer.slice(buffer.line_start(first)..m.range.start)?;
        let (quotes, columns) = crate::diagrams::nesting(&before, m.range.start, d);
        Some(Self {
            lines: first..last + 1,
            source: m.source.as_str().into(),
            quotes,
            columns,
            known: None,
            last: None,
        })
    }

    /// Take over what `old`, the math before an edit, knew: by source, and
    /// the last picture by place in the Document when there is as much.
    pub(crate) fn inherit(new: &mut [Self], old: &[Self]) {
        if new.iter().all(|n| n.known.is_some()) {
            return;
        }
        let known: HashMap<&str, &Self> = old
            .iter()
            .filter(|o| o.known.is_some())
            .map(|o| (&*o.source, o))
            .collect();
        let same = new.len() == old.len();
        for (i, n) in new.iter_mut().enumerate() {
            if n.known.is_some() {
                continue;
            }
            if let Some(o) = known.get(&*n.source) {
                (n.known, n.last) = (o.known.clone(), o.last.clone());
            } else if let Some(o) = old.get(i).filter(|_| same) {
                n.last = o.last.clone();
            }
        }
    }
}

/// How deep in quotes the text of `line` starts, and in how many columns
/// of list items: their markers, task boxes and indents.
fn line_lead(line: &str) -> (usize, usize) {
    let (mut quotes, mut columns) = (0, 0);
    let mut rest = line;
    loop {
        let before = rest.len();
        rest = rest.trim_start_matches(|c: char| {
            match c {
                '>' => quotes += 1,
                ' ' => columns += 1,
                '\t' => columns += 4,
                _ => return false,
            }
            true
        });
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let marker = if rest.starts_with(['-', '*', '+']) {
            1
        } else if (1..10).contains(&digits)
            && rest
                .get(digits..)
                .is_some_and(|r| r.starts_with(['.', ')']))
        {
            digits + 1
        } else {
            0
        };
        if marker > 0
            && rest
                .get(marker..)
                .is_some_and(|r| r.starts_with([' ', '\t']))
        {
            columns += marker;
            rest = rest.get(marker..).unwrap_or_default();
        } else if ["[ ] ", "[x] ", "[X] "].iter().any(|b| rest.starts_with(b)) {
            columns += 4;
            rest = rest.get(4..).unwrap_or_default();
        }
        if rest.len() == before {
            return (quotes, columns.min(80));
        }
    }
}

impl Editor {
    /// Use the app's store; done on each paint, which has the app.
    pub(crate) fn attach_math(&mut self, cx: &mut App) {
        if self.math_store.is_none() {
            self.math_store = Some(MathStore::global(cx));
        }
    }

    /// Changes when widths measured with math in them are out of date.
    pub(crate) fn late_math(&self) -> u64 {
        self.math_store.as_ref().map_or(0, |s| s.late.get())
    }

    /// The math shown as pictures on the line `start..end`, drawn as `decos`
    /// say, with the caret and selection at `cur`. Its source shows where it
    /// can't be drawn.
    pub(crate) fn math_in(
        &self,
        line: usize,
        start: usize,
        end: usize,
        decos: &[&Decorations],
        cur: &Cursor,
    ) -> Vec<Spot> {
        let Some(store) = &self.math_store else {
            return vec![];
        };
        let mut out = vec![];
        let mut lead = None;
        // A table too wide for the text column scrolls instead.
        let in_table = self.live.in_table(line);
        for d in decos {
            // A heading is all of its block, so it starts where that does.
            let first = d.spans.first().map_or(0, |s| s.range.start);
            let mut opening = d.spans.iter().take_while(|s| s.range.start == first);
            let scale = opening
                .find_map(|s| match s.style {
                    Style::Heading(n) => Some(crate::live::heading_scale(Some(n))),
                    _ => None,
                })
                .unwrap_or(1.0);
            let to = d.maths.partition_point(|m| m.range.start <= end);
            // Few in any one block that starts a line above and ends below:
            // found from the end back, as they don't nest.
            for m in d.maths[..to]
                .iter()
                .rev()
                .take_while(|m| m.range.end > start)
            {
                if m.block {
                    if self.hides_math(line) {
                        out.push(Spot {
                            range: m.range.clone(),
                            picture: None,
                        });
                    }
                    continue;
                }
                let r = &m.range;
                let touched = (r.start <= cur.caret && cur.caret <= r.end)
                    || (cur.sel.start < r.end && cur.sel.end > r.start);
                if touched || m.source.trim().is_empty() {
                    continue;
                }
                let source: Arc<str> = m.source.as_str().into();
                let (column, display) = self.view.metrics;
                let draw = |w: f32| {
                    let room = (w, LINE_H * scale);
                    store.get(&source, m.display, SIZE * scale, room, display)
                };
                // The line's room, past its quotes and list items. A column
                // resized a pixel at a time draws it again only now and
                // then.
                let room = *lead.get_or_insert_with(|| {
                    let text = self.buffer.slice(start..end).unwrap_or_default();
                    let (quotes, columns) = line_lead(&text);
                    let room = column
                        - crate::canvas::QUOTE_STEP * quotes as f32
                        - crate::diagrams::COLUMN_W * columns as f32;
                    (room / ROOM_STEP).floor() * ROOM_STEP
                });
                let drawn = match draw(ANY) {
                    // Too wide for the text column: smaller.
                    Some(Ok(p)) if p.width > room && room > 0.0 && !in_table => draw(room),
                    d => d,
                };
                if let Some(Ok(p)) = drawn {
                    out.push(Spot {
                        range: r.clone(),
                        picture: Some(p),
                    });
                }
            }
        }
        out.sort_by_key(|s| s.range.start);
        out
    }

    /// The caret or selection is in `b`, so its source shows.
    fn reveals_math(&self, b: &MathBlock) -> bool {
        self.view.mode != ViewMode::Reading && self.touches_lines(&b.lines)
    }

    /// The math on `line` shows as a picture in place of its lines now.
    fn hides_math(&self, line: usize) -> bool {
        let maths = &self.live.maths;
        let i = maths.partition_point(|b| b.lines.end <= line);
        maths
            .get(i)
            .filter(|b| b.lines.contains(&line))
            .is_some_and(|b| matches!(b.known, Some(Ok(_))) && !self.reveals_math(b))
    }

    /// Draw the math on lines of its own in `lines`, which are in view or
    /// nearly: true if that changed what is known of any.
    pub(crate) fn want_math(&mut self, lines: Range<usize>) -> bool {
        self.maths();
        let Some(store) = self.math_store.clone() else {
            return false;
        };
        let scale = self.view.metrics.1;
        let maths = &mut self.live.maths;
        let from = maths.partition_point(|b| b.lines.end <= lines.start);
        let mut changed = false;
        for b in &mut maths[from..] {
            if b.lines.start >= lines.end {
                break;
            }
            if b.known.is_some() {
                continue;
            }
            b.known = match store.get(&b.source, true, SIZE, (ANY, ANY), scale) {
                Some(Ok(p)) => {
                    let size = (p.width, p.ascent + p.descent);
                    b.last = Some((b.source.clone(), size));
                    Some(Ok(size))
                }
                Some(Err(e)) => Some(Err(e)),
                None => None,
            };
            changed |= b.known.is_some();
        }
        changed
    }

    /// How the math on lines of its own is drawn now, in order; none in
    /// Source Mode, nor what has not been in view yet, which shows as its
    /// source.
    pub(crate) fn math_looks(&mut self) -> Vec<DiagramLook> {
        self.maths();
        if !self.view.mode.rendered() || self.math_store.is_none() {
            return vec![];
        }
        let mut out = vec![];
        for b in &self.live.maths {
            let shown = self.reveals_math(b);
            let error = match &b.known {
                None => continue,
                Some(Err(e)) => Some(e.clone()),
                Some(Ok(_)) => None,
            };
            let picture = b.last.clone().filter(|_| shown || error.is_none());
            let room = self.picture_room(b.quotes, b.columns);
            let size = picture
                .as_ref()
                .map_or((0.0, 0.0), |(_, (w, h))| shown_size(*w, *h, room));
            let indent = crate::diagrams::COLUMN_W * b.columns as f32;
            out.push(DiagramLook {
                lines: b.lines.clone(),
                hidden: !shown && error.is_none(),
                picture: None,
                math: picture.map(|p| p.0),
                current: false,
                stale: error.is_some(),
                error,
                // In the middle of its place.
                x: indent + ((room - size.0) / 2.0).max(0.0),
                size,
            });
        }
        out
    }

    /// The pixels of the math `source`, on lines of its own, and where they
    /// go around a box `size` large: `(pad across, pad down)` past it.
    pub(crate) fn math_pixels(
        &self,
        source: &Arc<str>,
        size: (f32, f32),
    ) -> Option<(Arc<RenderImage>, f32)> {
        let store = self.math_store.as_ref()?;
        let p = store
            .get(source, true, SIZE, (ANY, ANY), self.view.metrics.1)?
            .ok()?;
        Some((p.image.clone(), p.pad * size.0 / p.width.max(1.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preview::MATH_TEXT;
    use crate::test_support::editor;
    use gpui_kit::{px, TestAppContext, VisualTestContext, WindowHandle};

    /// `text` painted, the caret at its end.
    fn painted(cx: &mut TestAppContext, text: &str) -> (WindowHandle<Editor>, VisualTestContext) {
        let w = editor(cx, text);
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        w.update(&mut vcx, |e, _, cx| {
            e.move_to(e.buffer.len_bytes(), false, false);
            cx.notify();
        })
        .unwrap();
        settle(w, &mut vcx);
        (w, vcx)
    }

    fn settle(w: WindowHandle<Editor>, vcx: &mut VisualTestContext) {
        for _ in 0..2 {
            w.update(vcx, |_, _, cx| cx.notify()).unwrap();
            vcx.run_until_parked();
        }
    }

    fn with<R>(
        w: WindowHandle<Editor>,
        vcx: &mut VisualTestContext,
        f: impl FnOnce(&mut Editor, &mut gpui_kit::Window) -> R,
    ) -> R {
        w.update(vcx, |e, window, _| f(e, window)).unwrap()
    }

    fn runs(vcx: &mut VisualTestContext) -> usize {
        vcx.update(|_, cx| MathStore::global(cx).runs.get())
    }

    /// Issue #139: math showed as its source.
    #[gpui_kit::test]
    fn math_in_a_line_is_drawn_until_the_caret_is_in_it(cx: &mut TestAppContext) {
        let text = "Take $x^2$, then $\\frac{a}{b}$ and $\\oops$.\n\nend\n";
        let (w, mut vcx) = painted(cx, text);
        with(w, &mut vcx, |e, window| {
            let v = e.line_view(0);
            assert_eq!(
                v.display,
                format!("Take {MATH_TEXT}, then {MATH_TEXT} and $\\oops$."),
                "what can't be drawn shows as its source"
            );
            assert_eq!(v.maths.len(), 2);
            for m in &v.maths {
                assert!(m.picture.ascent + m.picture.descent <= LINE_H + 1.0);
            }
            // The text goes on after the picture, and x maps back.
            let after = text.find(',').unwrap();
            let before = text.find('$').unwrap();
            let x = |e: &mut Editor, o| e.point_at(0, o, window).1;
            let wide = x(e, after) - x(e, before);
            assert!((wide - px(v.maths[0].picture.width)).abs() < px(0.1));
            let at = x(e, after) + px(1.0);
            assert_eq!(e.offset_in_row(0, 0, at, window), after);
            let in_it = x(e, before) + px(2.0);
            assert_eq!(e.offset_in_row(0, 0, in_it, window), before);
            // The caret at either end, or a selection over it.
            for caret in [before, before + 2, after] {
                e.move_to(caret, false, false);
                assert!(e
                    .line_view(0)
                    .display
                    .starts_with("Take $x^2$, then \u{fffc}"));
            }
            e.move_to(0, false, false);
            e.move_to(7, true, false);
            assert!(e.line_view(0).display.starts_with("Take $x^2$"));
            // Reading Mode never shows it; Source Mode always does.
            e.set_view_mode(ViewMode::Reading);
            assert_eq!(e.line_view(0).maths.len(), 2);
            e.set_view_mode(ViewMode::Source);
            assert_eq!(e.line_view(0).display, text.lines().next().unwrap());
            assert_eq!(e.buffer.text(), text, "drawing changes no Text");
        });
        assert_eq!(runs(&mut vcx), 3, "each drawn once");
    }

    #[gpui_kit::test]
    fn a_match_inside_math_marks_all_of_it(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, "a $x + y$ b\n\nend\n");
        with(w, &mut vcx, |e, _| {
            let v = e.line_view(0);
            assert_eq!((v.disp_of(4), v.disp_end(5)), (2, 2 + MATH_TEXT.len()));
            assert_eq!((v.disp_end(2), v.disp_end(9)), (2, 2 + MATH_TEXT.len()));
            assert_eq!(v.disp_end(1), 1);
        });
    }

    #[gpui_kit::test]
    fn math_over_lines_in_text_is_drawn_on_its_first(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, "a $x +\ny$ b\n\nend\n");
        with(w, &mut vcx, |e, _| {
            assert_eq!(e.line_view(0).display, format!("a {MATH_TEXT}"));
            assert_eq!(e.line_view(1).display, " b");
            e.move_to(8, false, false);
            assert_eq!(e.line_view(0).display, "a $x +");
        });
    }

    /// Neon: deleting the picture of math over lines left its last lines.
    #[gpui_kit::test]
    fn deleting_math_over_lines_takes_all_of_it(cx: &mut TestAppContext) {
        let text = "a $x +\ny$ b\n\nend\n";
        let (w, mut vcx) = painted(cx, text);
        w.update(&mut vcx, |e, window, _| {
            e.move_to(0, false, false);
            e.delete_by(true, crate::text_keys::Reach::RowEdge, Some(window));
            assert_eq!(e.buffer.text(), " b\n\nend\n");
            assert!(e.buffer.undo().is_some());
            assert_eq!(e.buffer.text(), text, "one step");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn math_in_headings_and_tables(cx: &mut TestAppContext) {
        let wide = "x + ".repeat(20) + "y";
        let text = format!("# T $x$\n\n$x$\n\n| a | ${wide}$ |\n|---|---|\n| $x$ | c |\n\nend\n");
        let (w, mut vcx) = painted(cx, &text);
        with(w, &mut vcx, |e, window| {
            let one = |e: &mut Editor, line| e.line_view(line).maths[0].picture.width;
            let (title, plain) = (one(e, 0), one(e, 2));
            assert!((title / plain - 1.6).abs() < 0.1, "{title} {plain}");
            let need = one(e, 4);
            let t = e.line_view(4).table.expect("a grid");
            let cols = crate::canvas::column_widths(e, &t, window);
            assert!(cols[1] >= need, "{cols:?} {need}");
            assert!(cols[0] < need);
        });
    }

    #[test]
    fn where_a_lines_text_starts() {
        assert_eq!(line_lead("text $x$"), (0, 0));
        assert_eq!(line_lead("> > - [ ] $x$"), (2, 8));
        assert_eq!(line_lead("  12. a"), (0, 6));
        assert_eq!(line_lead("\t- a"), (0, 6));
        assert_eq!(line_lead("-a $x$"), (0, 0));
        assert_eq!(line_lead("1234567890. a"), (0, 0));
    }

    /// Neon and Codex: wide math in quotes and lists was shrunk to the
    /// whole column, and ran past its line.
    #[gpui_kit::test]
    fn wide_math_in_quotes_and_lists_fits_its_line(cx: &mut TestAppContext) {
        let wide = "x + ".repeat(60) + "y";
        let text = format!("> > - [ ] ${wide}$\n\n1. ${wide}$\n\nend\n");
        let (w, mut vcx) = painted(cx, &text);
        with(w, &mut vcx, |e, window| {
            for line in [0, 2] {
                let (view, rows) = e.visual_line(line, window);
                let m = &view.maths[0];
                let (_, x, _) = rows.glyph_at(m.disp).expect("on a row");
                let left = crate::canvas::indent(&view, window);
                let width = px(e.view.column.width);
                assert!(left + x + px(m.picture.width) <= width + px(1.0), "{line}");
            }
        });
    }

    #[gpui_kit::test]
    fn text_with_math_wraps_around_it(cx: &mut TestAppContext) {
        let text = "some words $a + b + c$ ".repeat(40) + "\n\nend\n";
        let (w, mut vcx) = painted(cx, &text);
        with(w, &mut vcx, |e, window| {
            let (view, rows) = e.visual_line(0, window);
            assert!(rows.count() > 2);
            let width = e.view.column.width;
            for m in &view.maths {
                let (_, x, _) = rows.glyph_at(m.disp).expect("on a row");
                assert!(x + px(m.picture.width) <= px(width + 1.0));
            }
            assert_eq!(rows.position(0).0, 0);
        });
    }

    /// Issue #139: `$$` blocks showed as their source.
    #[gpui_kit::test]
    fn a_block_of_math_replaces_its_lines(cx: &mut TestAppContext) {
        let text = "intro\n\n$$\n\\sum_{i=0}^n i\n$$\n\n> $$x$$\n\n- $$\n  y\n  $$\n\nend\n";
        let (w, mut vcx) = painted(cx, text);
        with(w, &mut vcx, |e, _| {
            let looks = e.math_looks();
            let lines: Vec<_> = looks.iter().map(|l| l.lines.clone()).collect();
            assert_eq!(lines, [2..5, 6..7, 8..11]);
            assert!(looks.iter().all(|l| l.hidden && l.error.is_none()));
            let g = e.geometry_rc();
            assert!((g.height(2) - looks[0].picture_h()).abs() < 1.0);
            assert!(g.hidden(3) && g.hidden(4) && !g.hidden(5));
            assert_eq!(e.line_view(2).display, "");
            assert_eq!(e.line_view(6).quotes.len(), 1);
            assert!(!e.line_view(8).display.contains('$'));
            // It stands in the middle of the column.
            let (l, column) = (&looks[0], e.view.column.width);
            assert!((l.x + l.size.0 / 2.0 - column / 2.0).abs() < 10.0);
            // The caret in it: its source, and the picture under it.
            e.move_to(text.find("sum").unwrap(), false, false);
            let l = e.math_looks().remove(0);
            assert!(!l.hidden && l.math.is_some());
            assert_eq!(e.line_view(2).display, "$$");
            assert_eq!(e.line_view(3).display, "\\sum_{i=0}^n i");
            assert_eq!(e.geometry_rc().height(4), LINE_H + l.under());
        });
        settle(w, &mut vcx);
        with(w, &mut vcx, |e, _| {
            e.set_view_mode(ViewMode::Reading);
            assert!(e.math_looks()[0].hidden);
            e.set_view_mode(ViewMode::Source);
            assert!(e.math_looks().is_empty());
        });
    }

    /// Neon: clicking `$$x$$`, on one line, put the caret on the next.
    #[gpui_kit::test]
    fn clicking_a_picture_shows_its_source(cx: &mut TestAppContext) {
        let text = "$$x$$\n\nnext\n\n$$\ny\n$$\n\nend\n";
        let (w, mut vcx) = painted(cx, text);
        for (i, line) in [(0, 0), (1, 5)] {
            with(w, &mut vcx, |e, _| {
                e.move_to(e.buffer.len_bytes(), false, false);
            });
            settle(w, &mut vcx);
            with(w, &mut vcx, |e, _| {
                let middles = e.view.layout.as_ref().unwrap().hidden_pictures();
                assert_eq!(middles.len(), 2);
                let o = e.offset_at_point(middles[i]).unwrap();
                assert_eq!(e.buffer.line_of(o), line);
                e.move_to(o, false, false);
                assert!(!e.math_looks()[i].hidden);
            });
        }
    }

    /// Neon: scrolled straight to math not drawn before, the frame drew its
    /// picture over lines measured as shown.
    #[gpui_kit::test]
    fn a_jump_to_math_measures_it_as_drawn(cx: &mut TestAppContext) {
        let text = "para\n\n".repeat(400) + "$$\n\\sum_i i\n$$\n\n" + &"end\n\n".repeat(50);
        let (w, mut vcx) = painted(cx, &text);
        // As Find or the Outline does: the caret there, the view after it.
        w.update(&mut vcx, |e, _, cx| {
            e.move_to(text.find("end").unwrap(), false, false);
            e.view.follow_caret = true;
            cx.notify();
        })
        .unwrap();
        vcx.run_until_parked();
        with(w, &mut vcx, |e, _| {
            let look = e.math_looks().remove(0);
            assert!(look.hidden);
            let painted = e.view.layout.as_ref().unwrap();
            assert!(painted.geometry.hidden(801), "measured as drawn");
        });
    }

    #[gpui_kit::test]
    fn a_block_that_cannot_be_drawn_says_why(cx: &mut TestAppContext) {
        let text = "$$\nx^2\n$$\n\n$$\n\n$$\n\nend\n";
        let (w, mut vcx) = painted(cx, text);
        with(w, &mut vcx, |e, _| {
            assert_eq!(e.math_looks().len(), 1, "an empty one is text");
            // While it is being written the last picture stays, dimmed.
            e.move_to(6, false, false);
            assert!(e.replace_range(6..6, " \\frac", true));
        });
        settle(w, &mut vcx);
        with(w, &mut vcx, |e, _| {
            let l = e.math_looks().remove(0);
            assert!(!l.hidden && l.stale && l.math.is_some());
            assert!(l.error.is_some());
            // Away from it the source shows, with the reason alone.
            e.move_to(e.buffer.len_bytes(), false, false);
            let l = e.math_looks().remove(0);
            assert!(!l.hidden && l.math.is_none() && l.error.is_some());
            assert_eq!(e.line_view(0).display, "$$");
        });
    }

    /// Every edit leaves the same math as reading the text afresh.
    #[gpui_kit::test]
    fn math_is_followed_through_edits(cx: &mut TestAppContext) {
        let text = "a\n\n$$\nx\n$$\n\npara\n$$y$$\nmore\n\n- $$z$$\n\nq1\nzz\nq3\n\nend\n";
        let (w, mut vcx) = painted(cx, text);
        let edits: [(&str, &str, &str); 11] = [
            ("a\n", "a", "ab"),
            ("more", "more", "mo\nre"),
            ("$$y$$", "$$y$$", "$$yy$$"),
            ("$$yy$$", "$$yy$$", "$yy$$"),
            ("$yy$$", "$yy$$", "$$yy$$"),
            ("para", "para", "```"),
            ("```", "```", "para"),
            ("end", "end", "$$w$$"),
            ("x\n$$", "x\n$$", "x\n"),
            // The first `$$` of a paragraph, with math elsewhere.
            ("zz", "zz", "$$z$$"),
            ("$$z$$", "$$z$$", "$z$$"),
        ];
        for (find, old, new) in edits {
            with(w, &mut vcx, |e, _| {
                let at = e.buffer.text().find(find).unwrap();
                assert!(e.replace_range(at..at + old.len(), new, true));
                let has = |e: &mut Editor| -> Vec<(Range<usize>, Arc<str>)> {
                    let m = e.maths().iter();
                    m.map(|b| (b.lines.clone(), b.source.clone())).collect()
                };
                let now = has(e);
                e.live.reset();
                assert_eq!(now, has(e), "{new:?} for {old:?}");
            });
            settle(w, &mut vcx);
        }
        with(w, &mut vcx, |e, _| while e.buffer.undo().is_some() {});
    }

    /// Edits without a `$`, one after the other, that make a block's first
    /// `$$`, then math on a line of its own.
    #[gpui_kit::test]
    fn dollars_joined_by_deleting(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, "$$\nx\n$$\n\nr1\n$A$rr$B$\nr3\n\nend\n");
        with(w, &mut vcx, |e, _| {
            for gone in ["A", "B"] {
                let at = e.buffer.text().find(gone).unwrap();
                assert!(e.replace_range(at..at + 1, "", true));
                e.maths();
            }
            assert_eq!(e.maths().len(), 2);
        });
    }

    /// The first `$$` typed in a Document that had none.
    #[gpui_kit::test]
    fn the_first_block_is_found(cx: &mut TestAppContext) {
        let (w, mut vcx) = painted(cx, "one\n\n$x$$\n\nend\n");
        with(w, &mut vcx, |e, _| {
            assert!(e.replace_range(5..5, "$", true));
            assert_eq!(e.maths().len(), 1);
        });
    }

    /// Math that takes long shows as its source, and holds nothing up.
    #[gpui_kit::test]
    fn slow_math_is_drawn_in_the_background(cx: &mut TestAppContext) {
        let store = cx.update(MathStore::global);
        // With its patience: another test may be using every thread there
        // is, and then neither would have begun.
        store.held.set(true);
        let (w, mut vcx) = painted(cx, "a $x$ b\n\n$$y$$\n\nend\n");
        with(w, &mut vcx, |e, _| {
            assert_eq!(e.line_view(0).display, "a $x$ b");
        });
        store.held.set(false);
        for _ in 0..200 {
            std::thread::sleep(Duration::from_millis(5));
            vcx.executor().advance_clock(POLL * 2);
            settle(w, &mut vcx);
            if with(w, &mut vcx, |e, _| {
                e.line_view(0).maths.len() == 1 && e.math_looks().len() == 1
            }) {
                assert!(store.late.get() >= 2);
                return;
            }
        }
        panic!("never drawn");
    }

    /// Neon: each formula started a thread, however many there were; now
    /// those there is no thread for yet wait their turn.
    #[gpui_kit::test]
    fn much_math_at_once_is_all_drawn(cx: &mut TestAppContext) {
        let store = cx.update(MathStore::global);
        store.patience.set(Duration::ZERO);
        let line: String = (0..40).map(|i| format!("${i}x$ ")).collect();
        let (w, mut vcx) = painted(cx, &format!("{line}\n\nend\n"));
        for _ in 0..400 {
            std::thread::sleep(Duration::from_millis(5));
            vcx.executor().advance_clock(POLL * 2);
            settle(w, &mut vcx);
            if with(w, &mut vcx, |e, _| e.line_view(0).maths.len() == 40) {
                return;
            }
        }
        panic!("never all drawn");
    }

    #[gpui_kit::test]
    fn pictures_used_long_ago_are_dropped(cx: &mut TestAppContext) {
        let store = cx.update(MathStore::global);
        let get = |s: &str| store.get(&s.into(), false, 16.0, (ANY, ANY), 1.0);
        get("a").unwrap().unwrap();
        {
            let mut inner = store.inner.borrow_mut();
            assert!(inner.make_room().is_empty());
            inner.bytes += PIXELS_CAP;
            assert!(inner.make_room().is_empty(), "just used");
            assert!(inner.all_in_use.is_some(), "not looked at again at once");
            inner.all_in_use = None;
            let long_ago = Instant::now() - IN_USE * 2;
            inner.slots.values_mut().for_each(|s| s.used = long_ago);
            assert_eq!(inner.make_room().len(), 1);
            assert!(inner.slots.is_empty());
        }
    }
}
