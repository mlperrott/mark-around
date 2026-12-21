//! Diagrams: fenced code blocks whose info string starts with `mermaid`,
//! drawn in Live Preview and Reading Mode (PRD 4.3, ADR-0005).
//!
//! - **What shows** ([`Editor::diagram_looks`]). Away from the caret, and
//!   always in Reading Mode, the picture replaces the source: the block
//!   keeps its header row (its language badge and copy button), with the
//!   picture under it, and its other lines take no height
//!   (`LineBox::HIDDEN`). With the caret or selection in the block its
//!   source shows as in any code block, the picture under it. A source
//!   that cannot be drawn always shows, with the reason under it; while it
//!   is being edited the last picture stays, dimmed.
//! - **When it is drawn** ([`Editor::want_diagrams`]). Only Diagrams in
//!   view, or within a view's height of it, are drawn, on background
//!   threads; until then the source shows. One being edited waits for a
//!   pause in typing. A newer source stops the drawing of an older one.
//! - **What is kept.** [`DiagramStore`] holds results by source and
//!   Appearance for the whole app, and pixels under a byte budget. A block
//!   holds on to its last picture itself, so it never goes back to showing
//!   source because the store made room.
//!
//! Nothing here changes the Text (ADR-0002).

use crate::appearance::Appearance;
use crate::live::ViewMode;
use crate::Editor;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{
    App, AsyncApp, BackgroundExecutor, ClipboardItem, Context, EntityId, ForegroundExecutor,
    Global, Image, ImageFormat, Pixels, Point, RenderImage, Rgba, Window,
};
use markaround_mermaid::{raster, render, Cancel, Diagram, Failure, Fonts, Rgb, Theme};
use markaround_syntax::decorate::{Decorations, FencedCode, Style};
use markaround_text::Buffer;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// How long typing in a Diagram pauses before it is drawn again.
pub(crate) const PAUSE: Duration = Duration::from_millis(150);
/// Diagrams drawn at once, at most; the rest wait their turn.
const MAX_JOBS: usize = 2;
/// Pixels kept, at most, but never dropping any used this recently.
const PIXELS_CAP: usize = 16 * 1024 * 1024;
const IN_USE: Duration = Duration::from_secs(2);
/// Results kept, at most.
const MAX_SLOTS: usize = 256;
/// The space above and below a picture.
pub(crate) const PAD: f32 = 8.0;
/// The height of the line saying why a Diagram can't be drawn.
pub(crate) const ERROR_H: f32 = 24.0;
/// How far one column of a list item's indent moves its picture.
pub(crate) const COLUMN_W: f32 = 8.0;
/// A picture's place is never narrower than this.
const MIN_W: f32 = 40.0;
/// A picture is never shrunk smaller than this, so its labels stay
/// readable: one wider than its place then scrolls sideways.
pub(crate) const MIN_SCALE: f32 = 0.75;
/// The most device pixels a picture on screen is drawn with, in all and on
/// a side, so a few big Diagrams fit [`PIXELS_CAP`] together and any GPU
/// takes them; a bigger one is drawn with fewer and stretched.
const SCREEN_PIXELS: f32 = 3.0 * 1024.0 * 1024.0;
const SCREEN_SIDE: f32 = 4096.0;
/// Device pixels per logical pixel of a copied PNG.
const COPY_SCALE: f32 = 2.0;

/// The system's fonts, for SVG text: read on first use, which takes a
/// while, so never on the UI thread.
pub(crate) fn fonts() -> &'static Arc<Fonts> {
    static FONTS: OnceLock<Arc<Fonts>> = OnceLock::new();
    FONTS.get_or_init(|| Arc::new(Fonts::system()))
}

/// The colours Diagrams are drawn in: the app's.
fn theme(a: Appearance) -> Theme {
    let p = a.palette();
    let c = |c: Rgba| {
        let b = |x: f32| (x * 255.0).round() as u8;
        Rgb(b(c.r), b(c.g), b(c.b))
    };
    Theme {
        dark: a == Appearance::Dark,
        // The block's own background.
        canvas: c(p.code_block_bg),
        surface: c(p.background),
        container: c(p.surface_hover),
        text: c(p.text),
        muted: c(p.muted),
        border: c(p.faint),
        connector: c(p.muted),
        accent: c(p.accent),
        callout: c(p.banner_bg),
        success: c(p.alert_tip),
        warning: c(p.alert_warning),
        danger: c(p.alert_caution),
    }
}

/// What a drawn Diagram depends on: its source and the Appearance.
#[derive(Debug, Clone)]
pub(crate) struct Key {
    hash: u64,
    appearance: Appearance,
    source: Arc<str>,
}

impl Key {
    fn new(source: Arc<str>) -> Self {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        source.hash(&mut h);
        Self {
            hash: h.finish(),
            appearance: Appearance::Light,
            source,
        }
    }

    /// For the Appearance drawn now.
    fn now(&self) -> Self {
        Self {
            appearance: crate::appearance::appearance(),
            ..self.clone()
        }
    }
}

impl PartialEq for Key {
    fn eq(&self, o: &Self) -> bool {
        self.hash == o.hash
            && self.appearance == o.appearance
            && (Arc::ptr_eq(&self.source, &o.source) || self.source == o.source)
    }
}
impl Eq for Key {}
impl Hash for Key {
    fn hash<H: Hasher>(&self, h: &mut H) {
        h.write_u64(self.hash);
        h.write_u8(u8::from(self.appearance == Appearance::Dark));
    }
}

/// A drawn Diagram, and what it was drawn from.
#[derive(Debug)]
pub(crate) struct Picture {
    key: Key,
    pub(crate) diagram: Diagram,
}

/// A Diagram's result: its picture, or why it has none.
pub(crate) type Drawn = Result<Rc<Picture>, Rc<str>>;

/// Who wants a Diagram: one block of one view of one Document. When it
/// wants another, drawing the one before stops.
type Owner = (EntityId, crate::views::ViewId, usize);

enum State {
    /// Waiting for a pause in typing or its turn, or being drawn.
    Drawing {
        id: u64,
        cancel: Cancel,
    },
    Done(Drawn),
}

struct Slot {
    state: State,
    used: Instant,
}

/// A picture's pixels.
struct Raster {
    drawing: bool,
    image: Option<Arc<RenderImage>>,
    bytes: usize,
    used: Instant,
}

#[derive(Default)]
struct Inner {
    slots: HashMap<Key, Slot>,
    /// By the width asked for, which a picture too large is drawn under.
    pixels: HashMap<(Key, u32), Raster>,
    owners: HashMap<Owner, Key>,
    next: u64,
}

/// Every Document's drawn Diagrams.
pub(crate) struct DiagramStore {
    inner: RefCell<Inner>,
    /// Sending takes one of [`MAX_JOBS`] places, receiving gives it back.
    turns: (async_channel::Sender<()>, async_channel::Receiver<()>),
    bg: BackgroundExecutor,
    fg: ForegroundExecutor,
    app: AsyncApp,
    /// Diagrams drawn (for tests of the cache).
    #[cfg(test)]
    pub(crate) runs: std::cell::Cell<usize>,
    /// Pictures drawn again at another width.
    #[cfg(test)]
    rasters: std::cell::Cell<usize>,
}

struct StoreGlobal(Rc<DiagramStore>);
impl Global for StoreGlobal {}

impl DiagramStore {
    /// The app's store, made on first use.
    pub(crate) fn global(cx: &mut App) -> Rc<DiagramStore> {
        if let Some(g) = cx.try_global::<StoreGlobal>() {
            return g.0.clone();
        }
        let store = Rc::new(DiagramStore {
            inner: RefCell::default(),
            turns: async_channel::bounded(MAX_JOBS),
            bg: cx.background_executor().clone(),
            fg: cx.foreground_executor().clone(),
            app: cx.to_async(),
            #[cfg(test)]
            runs: Default::default(),
            #[cfg(test)]
            rasters: Default::default(),
        });
        cx.set_global(StoreGlobal(store.clone()));
        store
    }

    /// The result for `key`, if it is done.
    fn get(&self, key: &Key) -> Option<Drawn> {
        let mut inner = self.inner.borrow_mut();
        let slot = inner.slots.get_mut(key)?;
        slot.used = Instant::now();
        match &slot.state {
            State::Done(d) => Some(d.clone()),
            State::Drawing { .. } => None,
        }
    }

    /// `owner` shows `key`: draw it, unless that is done or under way,
    /// after a pause if it is being `edited`. `last` is the picture the owner
    /// holds, taken back if it is this one and was forgotten. `width` tells how many pixels
    /// wide a Diagram of some width and height will be shown.
    fn want(
        self: &Rc<Self>,
        owner: Owner,
        key: &Key,
        edited: bool,
        last: Option<&Rc<Picture>>,
        width: impl Fn(f32, f32) -> u32 + Send + 'static,
    ) {
        let mut inner = self.inner.borrow_mut();
        let inner = &mut *inner;
        if let Some(old) = inner.owners.insert(owner, key.clone()) {
            let stale = old != *key && !inner.owners.values().any(|k| *k == old);
            if let Some(State::Drawing { cancel, .. }) =
                inner.slots.get(&old).filter(|_| stale).map(|s| &s.state)
            {
                cancel.cancel();
                inner.slots.remove(&old);
            }
        }
        if inner.slots.contains_key(key) {
            return;
        }
        if inner.slots.len() >= MAX_SLOTS {
            inner.make_room();
        }
        if let Some(p) = last.filter(|p| p.key == *key) {
            let slot = Slot {
                state: State::Done(Ok(p.clone())),
                used: Instant::now(),
            };
            inner.slots.insert(key.clone(), slot);
            return;
        }
        let cancel = Cancel::default();
        inner.next += 1;
        let id = inner.next;
        inner.slots.insert(
            key.clone(),
            Slot {
                state: State::Drawing {
                    id,
                    cancel: cancel.clone(),
                },
                used: Instant::now(),
            },
        );
        let (me, key) = (Rc::downgrade(self), key.clone());
        let (bg, turns) = (self.bg.clone(), self.turns.clone());
        self.fg
            .spawn(async move {
                if edited {
                    bg.timer(PAUSE).await;
                }
                let current = |me: &Rc<Self>| {
                    matches!(
                        me.inner.borrow().slots.get(&key).map(|s| &s.state),
                        Some(State::Drawing { id: i, .. }) if *i == id
                    )
                };
                if !me.upgrade().is_some_and(|me| current(&me)) {
                    return;
                }
                turns.0.send(()).await.ok();
                // Its source may have changed while it waited.
                if !me.upgrade().is_some_and(|me| current(&me)) {
                    turns.1.try_recv().ok();
                    return;
                }
                let (source, theme) = (key.source.clone(), theme(key.appearance));
                let result = bg
                    .spawn(async move {
                        let d = render(&source, &theme, fonts(), &cancel)?;
                        if cancel.is_cancelled() {
                            return Err(Failure::Cancelled);
                        }
                        // Its pixels in the same go: one redraw shows it.
                        let w = width(d.width, d.height);
                        let p = raster(&d.svg, w as f32, fonts()).map_err(Failure::Error)?;
                        Ok((d, w, p))
                    })
                    .await;
                turns.1.try_recv().ok();
                let Some(me) = me.upgrade().filter(current) else {
                    return;
                };
                #[cfg(test)]
                me.runs.set(me.runs.get() + 1);
                let done = match result {
                    Ok((diagram, width, pixels)) => {
                        me.keep_pixels(&key, width, pixels);
                        Ok(Rc::new(Picture {
                            key: key.clone(),
                            diagram,
                        }))
                    }
                    Err(Failure::Error(e)) => Err(e.into()),
                    Err(Failure::Cancelled) => {
                        me.inner.borrow_mut().slots.remove(&key);
                        return;
                    }
                };
                if let Some(s) = me.inner.borrow_mut().slots.get_mut(&key) {
                    s.state = State::Done(done);
                }
                me.app.update(|cx| cx.refresh_windows());
            })
            .detach();
    }

    /// `p`'s pixels, `width` across if they are ready; else those last used
    /// of another width, or None, while they are drawn. Two places may show
    /// it at two widths, so each width has pixels of its own.
    fn pixels(self: &Rc<Self>, p: &Rc<Picture>, width: u32) -> Option<Arc<RenderImage>> {
        let mut inner = self.inner.borrow_mut();
        let now = Instant::now();
        let place = (p.key.clone(), width);
        if let Some(r) = inner.pixels.get_mut(&place) {
            r.used = now;
            if r.image.is_some() {
                return r.image.clone();
            }
        }
        let mut drawing = false;
        let mut other: Option<&mut Raster> = None;
        for (_, r) in inner.pixels.iter_mut().filter(|((k, _), _)| *k == p.key) {
            drawing |= r.drawing;
            if r.image.is_some() && other.as_ref().is_none_or(|o| o.used < r.used) {
                other = Some(r);
            }
        }
        let image = other.and_then(|r| {
            r.used = now;
            r.image.clone()
        });
        // One width at a time, so a window being resized asks only for the
        // latest. One that failed is not asked for again.
        if drawing || inner.pixels.contains_key(&place) {
            return image;
        }
        inner.pixels.insert(
            place,
            Raster {
                drawing: true,
                image: None,
                bytes: 0,
                used: now,
            },
        );
        #[cfg(test)]
        self.rasters.set(self.rasters.get() + 1);
        let (me, p) = (Rc::downgrade(self), p.clone());
        let (bg, turns) = (self.bg.clone(), self.turns.clone());
        self.fg
            .spawn(async move {
                turns.0.send(()).await.ok();
                let svg = p.diagram.svg.clone();
                let pixels = bg
                    .spawn(async move { raster(&svg, width as f32, fonts()) })
                    .await;
                turns.1.try_recv().ok();
                let Some(me) = me.upgrade() else { return };
                match pixels {
                    Ok(pixels) => me.keep_pixels(&p.key, width, pixels),
                    Err(e) => {
                        eprintln!("MarkAround: a diagram's pixels: {e}");
                        let place = (p.key.clone(), width);
                        if let Some(r) = me.inner.borrow_mut().pixels.get_mut(&place) {
                            r.drawing = false;
                        }
                    }
                }
                me.app.update(|cx| cx.refresh_windows());
            })
            .detach();
        image
    }

    fn keep_pixels(&self, key: &Key, width: u32, p: markaround_mermaid::Pixels) {
        let bytes = p.rgba.len();
        let Some(rgba) = image::RgbaImage::from_raw(p.width, p.height, p.rgba) else {
            return;
        };
        let mut inner = self.inner.borrow_mut();
        let new = Raster {
            drawing: false,
            image: Some(crate::images::to_render(rgba)),
            bytes,
            used: Instant::now(),
        };
        let mut dropped = vec![];
        if let Some(old) = inner.pixels.insert((key.clone(), width), new) {
            dropped.extend(old.image);
        }
        inner.evict_pixels(&mut dropped);
        drop(inner);
        // Give GPUI back their textures, but not while the app is updated.
        if !dropped.is_empty() {
            let app = self.app.clone();
            self.fg
                .spawn(async move {
                    app.update(|cx| {
                        for image in dropped {
                            cx.drop_image(image, None);
                        }
                    });
                })
                .detach();
        }
    }
}

impl Inner {
    /// Forget the older half of the results that are done.
    fn make_room(&mut self) {
        let mut done: Vec<(Instant, Key)> = self
            .slots
            .iter()
            .filter(|(_, s)| matches!(s.state, State::Done(_)))
            .map(|(k, s)| (s.used, k.clone()))
            .collect();
        done.sort_by_key(|d| d.0);
        done.truncate(MAX_SLOTS / 2);
        for (_, k) in done {
            self.slots.remove(&k);
        }
        // Blocks of closed Documents want nothing any more.
        let slots = &self.slots;
        self.owners.retain(|_, k| slots.contains_key(k));
    }

    /// Drop the pixels used longest ago, but none just used, until the rest
    /// fit [`PIXELS_CAP`].
    fn evict_pixels(&mut self, dropped: &mut Vec<Arc<RenderImage>>) {
        let now = Instant::now();
        let mut held: usize = self.pixels.values().map(|r| r.bytes).sum();
        while held > PIXELS_CAP {
            let oldest = self
                .pixels
                .iter()
                .filter(|(_, r)| !r.drawing && now.duration_since(r.used) >= IN_USE)
                .min_by_key(|(_, r)| r.used)
                .map(|(k, _)| k.clone());
            let Some(r) = oldest.and_then(|k| self.pixels.remove(&k)) else {
                break;
            };
            held -= r.bytes;
            dropped.extend(r.image);
        }
    }
}

/// `mermaid` in any case is within `bytes`: there may be a Diagram.
pub(crate) fn names_mermaid(bytes: impl Iterator<Item = u8>) -> bool {
    const WORD: u64 = u64::from_be_bytes(*b"\0mermaid");
    let mut last = 0u64;
    bytes.into_iter().any(|b| {
        last = (last << 8 | u64::from(b.to_ascii_lowercase())) & 0x00ff_ffff_ffff_ffff;
        last == WORD
    })
}

/// A Diagram in the Document, as the text is now.
#[derive(Debug, Clone)]
pub(crate) struct DiagramBlock {
    /// Its lines, fences included.
    pub lines: Range<usize>,
    /// Its source, by which it is drawn.
    key: Key,
    /// How deep in quotes it is, and in how many columns of list items.
    quotes: usize,
    columns: usize,
    /// The last picture drawn for it.
    last: Option<Rc<Picture>>,
}

/// How deep in quotes `at` is, in a block decorated as `d`, and in how many
/// columns of list items, `before` being its line up to it.
pub(crate) fn nesting(before: &str, at: usize, d: &Decorations) -> (usize, usize) {
    let quotes = d
        .spans
        .iter()
        .filter(|s| matches!(s.style, Style::Quote(_)))
        .filter(|s| s.range.start <= at && at < s.range.end)
        .count();
    let item = before.rsplit('>').next().unwrap_or_default();
    let columns = item
        .chars()
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum::<usize>()
        .saturating_sub(usize::from(quotes > 0))
        .min(40);
    (quotes, columns)
}

impl DiagramBlock {
    /// The Diagram in fenced block `f` of a block decorated as `d`, if it
    /// is one. An empty one is a code block like any other.
    pub(crate) fn of(f: &FencedCode, d: &Decorations, buffer: &Buffer) -> Option<Self> {
        if f.front_matter || !f.lang.as_deref()?.eq_ignore_ascii_case("mermaid") {
            return None;
        }
        let source = f.code_with(|r| buffer.slice(r))?;
        if source.trim().is_empty() {
            return None;
        }
        let before = buffer.slice(f.range.start..f.open.start)?;
        let (quotes, columns) = nesting(&before, f.open.start, d);
        let first = buffer.line_of(f.range.start);
        let last = buffer.line_of(f.range.end.max(f.range.start));
        Some(Self {
            lines: first..last + 1,
            key: Key::new(source.into()),
            quotes,
            columns,
            last: None,
        })
    }

    /// Take over the last pictures of `old`, the Diagrams before an edit:
    /// those of the same place in the Document when there are as many, else
    /// of the same source.
    pub(crate) fn inherit(new: &mut [Self], old: &[Self]) {
        let same = new.len() == old.len();
        for (i, n) in new.iter_mut().enumerate() {
            let from = if same {
                old.get(i)
            } else {
                old.iter().find(|o| o.key == n.key)
            };
            if n.last.is_none() {
                n.last = from.and_then(|o| o.last.clone());
            }
        }
    }
}

/// How a Diagram, or math on lines of its own (`math.rs`), is drawn now.
#[derive(Debug, Clone)]
pub(crate) struct DiagramLook {
    pub lines: Range<usize>,
    /// Its source is hidden: only its header row and picture show.
    pub hidden: bool,
    pub picture: Option<Rc<Picture>>,
    /// Math: the source its picture is of. It has no header row.
    pub math: Option<Arc<str>>,
    /// The picture is of the source as it is now.
    pub current: bool,
    /// The picture is of an earlier source: this one has an error.
    pub stale: bool,
    pub error: Option<Rc<str>>,
    /// Where the picture starts, from where the block's text does.
    pub x: f32,
    /// The picture's size, in logical pixels.
    pub size: (f32, f32),
}

impl DiagramLook {
    /// The line the picture and error are under.
    pub(crate) fn line(&self) -> usize {
        if self.hidden {
            self.lines.start
        } else {
            self.lines.end.saturating_sub(1).max(self.lines.start)
        }
    }

    /// The height of the picture's row, its padding included.
    pub(crate) fn picture_h(&self) -> f32 {
        if self.picture.is_some() || self.math.is_some() {
            self.size.1 + 2.0 * PAD
        } else {
            0.0
        }
    }

    /// The height under that line's text.
    pub(crate) fn under(&self) -> f32 {
        if self.over() {
            // At least something: it is drawn with what is under its line.
            return (self.picture_h() - crate::LINE_H).max(1.0);
        }
        self.picture_h() + if self.error.is_some() { ERROR_H } else { 0.0 }
    }

    /// The picture is drawn from the top of its line, not under its text.
    pub(crate) fn over(&self) -> bool {
        self.hidden && self.math.is_some()
    }
}

/// How large a Diagram `w` wide is shown in a place `room` wide: at its own
/// size, or shrunk to fit, but never below [`MIN_SCALE`].
fn fit(w: f32, room: f32) -> f32 {
    (room.max(MIN_W) / w.max(1.0)).clamp(MIN_SCALE, 1.0)
}

/// The size a Diagram `w` by `h` is shown at in a place `room` wide, as
/// [`fit`] says: never wider than the place when it is shrunk to fit it,
/// which rounding could otherwise make it.
pub(crate) fn shown_size(w: f32, h: f32, room: f32) -> (f32, f32) {
    let k = fit(w, room);
    let sw = if k > MIN_SCALE {
        (w * k).min(room.max(MIN_W))
    } else {
        w * k
    };
    (sw, h * k)
}

/// How many device pixels wide a picture shown at `size` logical pixels is
/// drawn: at `scale`, but within [`SCREEN_PIXELS`] and [`SCREEN_SIDE`].
fn device_width(size: (f32, f32), scale: f32) -> u32 {
    let (w, h) = (size.0 * scale, size.1 * scale);
    let k = (SCREEN_PIXELS / (w * h).max(1.0))
        .sqrt()
        .min(SCREEN_SIDE / w.max(1.0))
        .min(SCREEN_SIDE / h.max(1.0))
        .min(1.0);
    (w * k).round().max(1.0) as u32
}

impl Editor {
    /// Use the app's store; done on each paint, which has the app.
    pub(crate) fn attach_diagrams(&mut self, cx: &mut App) {
        if self.diagram_store.is_none() {
            self.diagram_store = Some(DiagramStore::global(cx));
        }
    }

    /// The caret or selection is in `b`, so its source shows.
    fn reveals(&self, b: &DiagramBlock) -> bool {
        if self.view.mode == ViewMode::Reading {
            return false;
        }
        // As its fences do (`FencedCode::holds`).
        self.touches_lines(&b.lines)
    }

    /// The caret or selection is in `lines`.
    pub(crate) fn touches_lines(&self, lines: &Range<usize>) -> bool {
        let start = self.buffer.line_start(lines.start);
        let end = self
            .buffer
            .line_end(lines.end.saturating_sub(1).max(lines.start));
        let sel = self.sel();
        (start <= self.view.caret && self.view.caret <= end) || (sel.start < end && sel.end > start)
    }

    /// The Diagram holding `line` shows its picture in place of its source
    /// now: as `diagram_looks` decides it, for one block, from the text and
    /// caret as they are, not from a geometry built before they changed.
    pub(crate) fn hides_source(&self, line: usize) -> bool {
        let Some(b) = self.live.diagrams.iter().find(|b| b.lines.contains(&line)) else {
            return false;
        };
        if self.reveals(b) {
            return false;
        }
        // A picture that cannot be drawn again shows its source, with why.
        let drawn = self
            .diagram_store
            .as_ref()
            .and_then(|s| s.get(&b.key.now()));
        match drawn {
            Some(Err(_)) => false,
            Some(Ok(_)) => true,
            None => b.last.is_some(),
        }
    }

    /// The width a picture in `b` has.
    fn room(&self, b: &DiagramBlock) -> f32 {
        self.picture_room(b.quotes, b.columns)
    }

    /// The width a picture has in `quotes` quotes and `columns` columns of
    /// list items.
    pub(crate) fn picture_room(&self, quotes: usize, columns: usize) -> f32 {
        self.view.column.width
            - crate::canvas::QUOTE_STEP * quotes as f32
            - COLUMN_W * columns as f32
            - crate::canvas::CODE_INSET
    }

    /// How each Diagram and math on lines of its own is drawn now, in
    /// order.
    pub(crate) fn block_looks(&mut self) -> Vec<DiagramLook> {
        let mut looks = self.diagram_looks();
        let maths = self.math_looks();
        if !maths.is_empty() {
            looks.extend(maths);
            looks.sort_by_key(|l| l.lines.start);
        }
        looks
    }

    /// How each Diagram is drawn now, in order; none in Source Mode.
    pub(crate) fn diagram_looks(&mut self) -> Vec<DiagramLook> {
        let Some(store) = self.diagram_store.clone() else {
            return vec![];
        };
        if self.diagrams().is_empty() {
            return vec![];
        }
        let blocks = std::mem::take(&mut self.live.diagrams);
        let (blocks, looks) = blocks
            .into_iter()
            .map(|mut b| {
                let key = b.key.now();
                // The store may have forgotten what the block still holds.
                let held = || b.last.clone().filter(|p| p.key == key).map(Ok);
                let drawn = store.get(&key).or_else(held);
                let current = matches!(drawn, Some(Ok(_)));
                let error = match drawn {
                    Some(Ok(p)) => {
                        b.last = Some(p);
                        None
                    }
                    Some(Err(e)) => Some(e),
                    None => None,
                };
                let shown = self.reveals(&b);
                let picture = b.last.clone().filter(|_| shown || error.is_none());
                let room = self.room(&b);
                let size = picture.as_ref().map_or((0.0, 0.0), |p| {
                    shown_size(p.diagram.width, p.diagram.height, room)
                });
                let look = DiagramLook {
                    lines: b.lines.clone(),
                    hidden: !shown && picture.is_some(),
                    current,
                    stale: error.is_some(),
                    picture,
                    math: None,
                    error,
                    x: COLUMN_W * b.columns as f32,
                    size,
                };
                (b, look)
            })
            .unzip();
        self.live.diagrams = blocks;
        looks
    }

    /// The Diagrams with a line in `lines` are in view, or nearly: have
    /// them drawn.
    pub(crate) fn want_diagrams(&mut self, lines: Range<usize>, me: EntityId) {
        let Some(store) = self.diagram_store.clone() else {
            return;
        };
        self.diagrams();
        let scale = self.view.metrics.1;
        for (i, b) in self.live.diagrams.iter().enumerate() {
            if b.lines.start < lines.end && lines.start < b.lines.end {
                let room = self.room(b);
                store.want(
                    (me, self.view.id, i),
                    &b.key.now(),
                    self.reveals(b),
                    b.last.as_ref(),
                    move |w, h| device_width(shown_size(w, h, room), scale),
                );
            }
        }
    }

    /// The pixels to draw `look`'s picture with, if they are ready.
    pub(crate) fn diagram_pixels(&self, look: &DiagramLook) -> Option<Arc<RenderImage>> {
        let width = device_width(look.size, self.view.metrics.1);
        self.diagram_store
            .as_ref()?
            .pixels(look.picture.as_ref()?, width)
    }

    /// The first line and the picture of the Diagram holding `offset`, when
    /// its source as it is now is drawn; for copying it.
    pub(crate) fn diagram_at(&mut self, offset: usize) -> Option<(usize, Rc<Picture>)> {
        if offset > self.buffer.len_bytes() {
            return None;
        }
        let line = self.buffer.line_of(offset);
        let looks = self.diagram_looks();
        let l = looks.into_iter().find(|l| l.lines.contains(&line))?;
        Some((l.lines.start, l.picture.filter(|_| l.current)?))
    }
}

/// What a Diagram is copied as: a picture, or the SVG's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CopyAs {
    Png,
    Svg,
}

impl Editor {
    /// Copy the Diagram holding `offset`, in the colours it is drawn in and
    /// on its background. The caret and the Document are left alone. False,
    /// copying nothing, outside a Diagram or while it is not drawn.
    pub(crate) fn copy_diagram(
        &mut self,
        offset: usize,
        to: CopyAs,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((first, p)) = self.diagram_at(offset) else {
            return false;
        };
        let start = self.buffer.line_start(first);
        match to {
            CopyAs::Svg => {
                cx.write_to_clipboard(ClipboardItem::new_string(p.diagram.svg.clone()));
                self.say_copied(start, "Diagram copied as SVG", cx);
            }
            CopyAs::Png => {
                let revision = self.buffer.revision();
                let diagram = p.diagram.clone();
                let file = cx.background_executor().spawn(async move { png(&diagram) });
                cx.spawn(async move |e, cx| {
                    let file = file.await;
                    e.update(cx, |e, cx| {
                        match file {
                            Ok(bytes) => {
                                let image = Image::from_bytes(ImageFormat::Png, bytes);
                                cx.write_to_clipboard(ClipboardItem::new_image(&image));
                                // The block may have moved meanwhile.
                                if e.buffer.revision() == revision {
                                    e.say_copied(start, "Diagram copied as PNG", cx);
                                }
                                if cfg!(any(target_os = "linux", target_os = "freebsd")) {
                                    // GPUI offers other apps only text there.
                                    e.status.set(crate::notice::Notice::info(
                                        "On Linux only MarkAround can paste a copied picture.",
                                    ));
                                }
                            }
                            Err(why) => e.status.set(crate::notice::Notice::error(format!(
                                "The diagram could not be copied: {why}"
                            ))),
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
        }
        true
    }

    /// Open the Diagram holding `offset` in a dialog of its own, to zoom and
    /// pan. False, opening nothing, outside a Diagram, while it is not
    /// drawn, or while another dialog is open.
    pub(crate) fn open_diagram(
        &mut self,
        offset: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((_, p)) = self.diagram_at(offset) else {
            return false;
        };
        crate::diagram_view::open(p.diagram.clone(), window, cx).is_some()
    }

    /// Open the menu of the Diagram starting at `block`, at `at` in the
    /// window, with the keyboard in it.
    pub(crate) fn open_diagram_menu(
        &mut self,
        block: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let me = cx.entity().downgrade();
        let revision = self.buffer.revision();
        let menu = PopupMenu::build(window, cx, move |mut m, _, _| {
            let open = me.clone();
            m = m
                .item(
                    PopupMenuItem::new("Open Diagram").on_click(move |_, window, cx| {
                        open.update(cx, |e, cx| {
                            // The menu goes first, giving the keyboard back,
                            // without its dismissal taking it from the dialog;
                            // closing the dialog gives it back again.
                            e.close_menu(window, cx);
                            if e.buffer.revision() == revision {
                                e.open_diagram(block, window, cx);
                            }
                            cx.notify();
                        })
                        .ok();
                    }),
                )
                .separator();
            for (label, to) in [
                ("Copy Source", None),
                ("Copy Diagram as PNG", Some(CopyAs::Png)),
                ("Copy Diagram as SVG", Some(CopyAs::Svg)),
            ] {
                let me = me.clone();
                m = m.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    me.update(cx, |e, cx| {
                        // An Agent Edit while it was open may have moved the
                        // Diagram.
                        if e.buffer.revision() != revision {
                            return;
                        }
                        match to {
                            Some(to) => e.copy_diagram(block, to, cx),
                            None => e.copy_code_block(block, cx),
                        };
                        cx.notify();
                    })
                    .ok();
                }));
            }
            m
        });
        self.show_menu(menu, at, window, cx);
    }

    /// The Diagrams drawn as pictures, for assistive technology: where each
    /// is, its name and its source.
    pub(crate) fn diagram_names(&mut self) -> Vec<(Range<usize>, String, String)> {
        // Only the lines the tree holds: each has its source copied.
        let (first, last) = crate::a11y::window_lines(&self.buffer, self.view.caret);
        let looks = self.diagram_looks();
        looks
            .iter()
            .zip(&self.live.diagrams)
            .filter(|(l, _)| l.lines.start < last && first < l.lines.end)
            .filter_map(|(l, b)| {
                let p = l.picture.as_ref().filter(|_| l.hidden)?;
                let start = self.buffer.line_start(b.lines.start);
                let end = self.buffer.line_end(b.lines.end.saturating_sub(1));
                Some((
                    start..end,
                    format!("Diagram ({})", p.diagram.kind),
                    b.key.source.to_string(),
                ))
            })
            .collect()
    }
}

/// `d` as a PNG file, at twice its size. Takes a moment: not for the UI
/// thread.
pub(crate) fn png(d: &Diagram) -> Result<Vec<u8>, String> {
    let p = raster(&d.svg, d.width * COPY_SCALE, fonts())?;
    let img = image::RgbaImage::from_raw(p.width, p.height, p.rgba).ok_or("no pixels")?;
    let mut out = std::io::Cursor::new(vec![]);
    img.write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::*;
    use crate::LINE_H;
    use gpui_kit::{
        point, px, ClipboardEntry, Modifiers, MouseButton, TestAppContext, VisualTestContext,
        WindowHandle,
    };

    const FLOW: &str = "flowchart TD\n    A[Start] --> B[End]\n";

    fn doc(source: &str) -> String {
        format!("intro\n\n```mermaid\n{source}```\n\nend\n")
    }

    fn editor(
        cx: &mut TestAppContext,
        text: &str,
        mode: ViewMode,
    ) -> (WindowHandle<Editor>, VisualTestContext) {
        let text = text.to_string();
        let w = cx.add_window(move |_, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(text.as_bytes()).unwrap();
            e.view.mode = mode;
            e.live.reset();
            e
        });
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        settle(w, &mut vcx);
        (w, vcx)
    }

    /// Draw, let Diagrams finish (the pause included), and draw again.
    fn settle(w: WindowHandle<Editor>, vcx: &mut VisualTestContext) {
        for _ in 0..3 {
            w.update(vcx, |_, _, cx| cx.notify()).unwrap();
            vcx.run_until_parked();
            vcx.executor().advance_clock(PAUSE * 2);
            vcx.run_until_parked();
        }
    }

    fn runs(vcx: &mut VisualTestContext) -> usize {
        vcx.update(|_, cx| DiagramStore::global(cx).runs.get())
    }

    fn with<R>(
        w: WindowHandle<Editor>,
        vcx: &mut VisualTestContext,
        f: impl FnOnce(&mut Editor) -> R,
    ) -> R {
        w.update(vcx, |e, _, _| f(e)).unwrap()
    }

    #[gpui_kit::test]
    fn a_diagram_replaces_its_source_until_the_caret_is_in_it(cx: &mut TestAppContext) {
        let text = doc(FLOW);
        let (w, mut vcx) = editor(cx, &text, ViewMode::Live);
        with(w, &mut vcx, |e| {
            let looks = e.diagram_looks();
            assert_eq!(looks.len(), 1);
            let l = &looks[0];
            assert_eq!(l.lines, 2..6);
            assert!(l.hidden && l.error.is_none() && !l.stale);
            let p = l.picture.clone().expect("drawn");
            assert_eq!(p.diagram.kind, "flowchart");
            let g = e.geometry_rc();
            assert_eq!(g.height(2), LINE_H + l.under());
            assert!((3..6).all(|n| g.hidden(n)), "only the header row stands");
            assert_eq!(g.y_of(6), 2.0 * LINE_H + g.height(2));
            assert!(e.diagram_pixels(l).is_some(), "its pixels are ready");
        });
        // The caret in it: its source, and the picture under the last line.
        with(w, &mut vcx, |e| {
            e.move_to(text.find("A[").unwrap(), false, false)
        });
        settle(w, &mut vcx);
        with(w, &mut vcx, |e| {
            let l = e.diagram_looks().remove(0);
            assert!(!l.hidden && l.picture.is_some());
            let g = e.geometry_rc();
            assert_eq!(g.height(2), LINE_H);
            assert_eq!(g.height(3), LINE_H);
            assert_eq!(g.height(5), LINE_H + l.under());
            // A selection reaching into it shows it too.
            e.move_to(0, false, false);
            assert!(e.diagram_looks()[0].hidden);
            e.move_to(text.find("flow").unwrap(), true, false);
            e.view.caret = 0;
            e.view.anchor = text.find("flow").unwrap();
            assert!(!e.diagram_looks()[0].hidden);
            assert_eq!(e.buffer.text(), text, "drawing changes no Text");
            assert!(!e.buffer.is_dirty());
        });
        assert_eq!(runs(&mut vcx), 1, "drawn once");
    }

    #[gpui_kit::test]
    fn reading_mode_never_shows_source_and_source_mode_never_a_picture(cx: &mut TestAppContext) {
        let text = doc(FLOW);
        let (w, mut vcx) = editor(cx, &text, ViewMode::Reading);
        with(w, &mut vcx, |e| {
            e.move_to(text.find("A[").unwrap(), false, false);
            assert!(e.diagram_looks()[0].hidden);
            e.view.mode = ViewMode::Source;
            assert!(e.diagram_looks().is_empty());
            assert!((0..8).all(|l| !e.geometry_rc().hidden(l)));
        });
    }

    #[gpui_kit::test]
    fn a_source_with_an_error_shows_with_the_reason(cx: &mut TestAppContext) {
        let text = doc("flowchart TD\n    A[Start --> B\n");
        for mode in [ViewMode::Live, ViewMode::Reading] {
            let (w, mut vcx) = editor(cx, &text, mode);
            with(w, &mut vcx, |e| {
                let l = e.diagram_looks().remove(0);
                assert!(!l.hidden && l.picture.is_none());
                assert!(l.error.as_ref().unwrap().contains("Unterminated"));
                assert_eq!(l.under(), ERROR_H);
                assert_eq!(e.geometry_rc().height(5), LINE_H + ERROR_H);
                assert!(e.diagram_at(text.find("A[").unwrap()).is_none());
            });
        }
    }

    #[gpui_kit::test]
    fn the_last_picture_stays_while_its_source_is_edited(cx: &mut TestAppContext) {
        let text = doc(FLOW);
        let (w, mut vcx) = editor(cx, &text, ViewMode::Live);
        let at = text.find("[End]").unwrap() + 4;
        with(w, &mut vcx, |e| {
            e.move_to(at, false, false);
            assert!(e.diagram_looks()[0].picture.is_some());
            e.insert("ing", true);
            let l = e.diagram_looks().remove(0);
            assert!(l.picture.is_some() && !l.stale && l.error.is_none());
            // Not for copying: it is not what the source says.
            assert!(e.diagram_at(at).is_none());
        });
        settle(w, &mut vcx);
        with(w, &mut vcx, |e| {
            let p = e.diagram_at(at).expect("drawn again");
            assert!(p.1.diagram.svg.contains("Ending"));
            // Broken: dimmed, with the reason.
            e.delete(true);
        });
        settle(w, &mut vcx);
        with(w, &mut vcx, |e| {
            let l = e.diagram_looks().remove(0);
            assert!(l.stale && l.error.is_some());
            assert!(l.picture.unwrap().diagram.svg.contains("Ending"));
            // Away from it, the source with the reason alone.
            e.move_to(0, false, false);
            let l = e.diagram_looks().remove(0);
            assert!(!l.hidden && l.picture.is_none() && l.error.is_some());
            e.undo();
        });
        settle(w, &mut vcx);
        with(w, &mut vcx, |e| {
            assert!(e.diagram_looks()[0].error.is_none())
        });
    }

    /// Typing fast draws only what is there after the pause, and an edit
    /// elsewhere draws nothing again.
    #[gpui_kit::test]
    fn a_pause_in_typing_comes_before_drawing(cx: &mut TestAppContext) {
        let text = doc(FLOW);
        let (w, mut vcx) = editor(cx, &text, ViewMode::Live);
        assert_eq!(runs(&mut vcx), 1);
        let at = text.find("[End]").unwrap() + 4;
        with(w, &mut vcx, |e| e.move_to(at, false, false));
        for c in ["i", "n", "g"] {
            w.update(&mut vcx, |e, _, cx| {
                e.insert(c, true);
                cx.notify();
            })
            .unwrap();
            vcx.run_until_parked();
            vcx.executor().advance_clock(PAUSE / 3);
            vcx.run_until_parked();
        }
        assert_eq!(runs(&mut vcx), 1, "still typing");
        settle(w, &mut vcx);
        assert_eq!(runs(&mut vcx), 2, "the last source only");
        with(w, &mut vcx, |e| {
            e.move_to(0, false, false);
            e.insert("x\n\n", true);
            assert!(e.diagram_looks()[0].hidden, "it moved with its picture");
        });
        settle(w, &mut vcx);
        assert_eq!(runs(&mut vcx), 2);
    }

    #[gpui_kit::test]
    fn diagrams_are_found_wherever_a_fence_can_be(cx: &mut TestAppContext) {
        let text = "- item\n\n  ~~~ MERMAID title\r\n  pie\r\n    \"a\" : 1\r\n  ~~~\n\n> > ```mermaid\n> > pie\n> >   \"a\" : 2\n> > ```\n\n> [!NOTE]\n> ```mermaid\n> pie\n>   \"a\" : 3\n> ```\n\n```mermaidx\npie\n```\n\n    ```mermaid\n    pie\n\n```mermaid\n```\n";
        let (w, mut vcx) = editor(cx, text, ViewMode::Live);
        with(w, &mut vcx, |e| {
            let d: Vec<_> = e
                .diagrams()
                .iter()
                .map(|d| {
                    (
                        d.lines.clone(),
                        d.quotes,
                        d.columns,
                        d.key.source.to_string(),
                    )
                })
                .collect();
            assert_eq!(
                d,
                [
                    (2..6, 0, 2, "pie\r\n  \"a\" : 1\r\n".to_string()),
                    (7..11, 2, 0, "pie\n  \"a\" : 2\n".to_string()),
                    (13..17, 1, 0, "pie\n  \"a\" : 3\n".to_string()),
                ]
            );
            e.move_to(text.len(), false, false);
            let looks = e.diagram_looks();
            assert!(looks.iter().all(|l| l.hidden), "{looks:?}");
            assert_eq!(looks[0].x, 2.0 * COLUMN_W);
        });
    }

    /// A Diagram is shrunk to fit its place, but never past `MIN_SCALE`.
    #[test]
    fn a_diagram_shrinks_no_further_than_min_scale() {
        assert_eq!(fit(500.0, 640.0), 1.0);
        assert_eq!(fit(800.0, 640.0), 0.8);
        assert_eq!(fit(4000.0, 640.0), MIN_SCALE);
    }

    /// Neon: a Diagram shrunk to fit is never wider than its place, which
    /// rounding made it, giving it a scrollbar it has no use for.
    #[test]
    fn a_diagram_shrunk_to_fit_is_no_wider_than_its_place() {
        assert!(522.23 * fit(522.23, 474.0) > 474.0);
        assert_eq!(shown_size(522.23, 100.0, 474.0).0, 474.0);
        assert_eq!(shown_size(4000.0, 100.0, 474.0).0, 3000.0);
    }

    /// Neon: a big Diagram is drawn with a capped number of pixels, so it
    /// can't crowd the others out of the cache or exceed a GPU's textures.
    #[test]
    fn a_big_diagram_is_drawn_with_capped_pixels() {
        assert_eq!(device_width((600.0, 400.0), 2.0), 1200);
        let w = device_width((3000.0, 2000.0), 2.0) as f32;
        assert!(w * (w * 2.0 / 3.0) <= SCREEN_PIXELS * 1.01, "{w}");
        assert!(device_width((9000.0, 100.0), 2.0) as f32 <= SCREEN_SIDE);
    }

    /// The same Diagram at two widths keeps pixels for both: neither takes
    /// the other's place, which would have them drawn again for ever. It is
    /// a little too wide for either place, so is shrunk in both.
    #[gpui_kit::test]
    fn one_diagram_at_two_widths_settles(cx: &mut TestAppContext) {
        let source = "flowchart LR\n    A --> B --> C --> D\n";
        let block = format!("```mermaid\n{source}```\n");
        let quoted: String = block.lines().map(|l| format!("> {l}\n")).collect();
        let text = format!("top\n\n{block}\n{quoted}");
        let (w, mut vcx) = editor(cx, &text, ViewMode::Live);
        settle(w, &mut vcx);
        let widths = with(w, &mut vcx, |e| {
            let l = e.diagram_looks();
            assert!(l.iter().all(|l| l.hidden));
            (l[0].size.0, l[1].size.0)
        });
        assert!(widths.0 > widths.1 + 2.0, "{widths:?}");
        let rasters = |vcx: &mut VisualTestContext| {
            vcx.update(|_, cx| DiagramStore::global(cx).rasters.get())
        };
        let drawn = rasters(&mut vcx);
        assert_eq!((runs(&mut vcx), drawn), (1, 1));
        settle(w, &mut vcx);
        assert_eq!(rasters(&mut vcx), drawn);
    }

    /// Reading Mode hides every Diagram's source: the arrows go past it.
    #[gpui_kit::test]
    fn arrows_go_past_a_diagram_in_reading_mode(cx: &mut TestAppContext) {
        let (w, mut vcx) = editor(cx, &doc(FLOW), ViewMode::Reading);
        let mut step = |dir: isize| {
            w.update(&mut vcx, |e, window, _| {
                e.vertical(dir, false, window);
                e.buffer.line_of(e.view.caret)
            })
            .unwrap()
        };
        assert_eq!([step(1), step(1), step(1), step(1)], [1, 2, 6, 7]);
        assert_eq!([step(-1), step(-1), step(-1)], [6, 2, 1]);
    }

    /// A picture the store forgot to make room is taken back from its block.
    #[gpui_kit::test]
    fn a_forgotten_picture_is_not_drawn_again(cx: &mut TestAppContext) {
        let text = doc(FLOW);
        let (w, mut vcx) = editor(cx, &text, ViewMode::Live);
        let drawn = runs(&mut vcx);
        vcx.update(|_, cx| DiagramStore::global(cx).inner.borrow_mut().slots.clear());
        let at = text.find("A[").unwrap();
        with(w, &mut vcx, |e| assert!(e.diagram_at(at).is_some()));
        settle(w, &mut vcx);
        with(w, &mut vcx, |e| assert!(e.diagram_at(at).is_some()));
        assert_eq!(runs(&mut vcx), drawn);
    }

    /// After any edits, the Diagrams kept from before are those a fresh look
    /// at the whole Document finds.
    #[gpui_kit::test]
    fn any_edits_keep_the_diagrams_found_current(cx: &mut TestAppContext) {
        use proptest::prelude::*;
        use proptest::test_runner::{Config, TestRunner};
        const PIECES: [&str; 18] = [
            "\n",
            "\n\n",
            "```mermaid\n",
            "```\n",
            "```",
            "~~~mermaid\n",
            "~~~\n",
            "pie\n",
            "mermaid",
            "> ",
            "- ",
            "  ",
            "    ",
            "é",
            "| a |\n",
            "# h\n",
            "\r\n",
            "\n- x\n\n  ```mermaid\n  pie\n  ```\n",
        ];
        const TEXT: &str = "intro\n\n```mermaid\npie\n```\n\n- x\n\n  ```mermaid\n  a\n  ```\n\n\
            para\n\n> ```mermaid\n> b\n> ```\n\n~~~mermaid\nc\n~~~\n\nend\n";
        let (w, vcx) = editor(cx, TEXT, ViewMode::Live);
        let vcx = RefCell::new(vcx);
        let seen = |e: &mut Editor| -> Vec<_> {
            e.diagrams()
                .iter()
                .map(|d| {
                    (
                        d.lines.clone(),
                        d.key.source.to_string(),
                        d.quotes,
                        d.columns,
                    )
                })
                .collect()
        };
        let edit = (any::<prop::sample::Index>(), 0usize..12, 0..PIECES.len());
        let edits = prop::collection::vec(edit, 1..12);
        TestRunner::new(Config::default())
            .run(&edits, |edits| {
                with(w, &mut vcx.borrow_mut(), |e| {
                    e.buffer = Buffer::open(TEXT.as_bytes()).unwrap();
                    e.live.reset();
                    e.diagrams();
                    for (at, remove, piece) in edits {
                        let len = e.buffer.len_bytes();
                        let at = e.buffer.grapheme_floor(at.index(len + 1));
                        let end = e.buffer.grapheme_floor((at + remove).min(len)).max(at);
                        e.replace_range(at..end, PIECES[piece], true);
                        // Each edit builds on what the one before kept.
                        e.diagrams();
                    }
                    let kept = seen(e);
                    e.live.reset();
                    prop_assert_eq!(kept, seen(e), "{:?}", e.buffer.text());
                    Ok(())
                })
            })
            .unwrap();
    }

    /// An edit looks only at the blocks it touched, not at every other
    /// Diagram again.
    #[gpui_kit::test]
    fn an_edit_leaves_other_blocks_alone(cx: &mut TestAppContext) {
        let text = format!("- a\n- b\n\n{}", doc(FLOW).repeat(20));
        let (w, mut vcx) = editor(cx, &text, ViewMode::Live);
        with(w, &mut vcx, |e| {
            let was: Vec<_> = e.diagrams().iter().map(|d| d.lines.clone()).collect();
            let scans = e.live.diagram_scans;
            assert!(e.replace_range(3..3, "\n- c", true));
            let now: Vec<_> = e.diagrams().iter().map(|d| d.lines.clone()).collect();
            let moved: Vec<_> = was.iter().map(|l| l.start + 1..l.end + 1).collect();
            assert_eq!(now, moved);
            assert_eq!(e.live.diagram_scans, scans + 1, "the list");
        });
    }

    /// The fast paths agree with looking at the whole Document again.
    #[gpui_kit::test]
    fn edits_keep_the_diagrams_found_current(cx: &mut TestAppContext) {
        let text = "a\n\n```mermai\npie\n  \"a\" : 1\n```\n\n- x\n\n  ```mermaid\n  pie\n  ```\n";
        let (w, mut vcx) = editor(cx, text, ViewMode::Live);
        let seen = |e: &mut Editor| -> Vec<(Range<usize>, String)> {
            e.diagrams()
                .iter()
                .map(|d| (d.lines.clone(), d.key.source.to_string()))
                .collect()
        };
        let edits: [(&str, usize, usize, &str); 7] = [
            (
                "the word is finished",
                text.find("mermai\n").unwrap() + 6,
                0,
                "d",
            ),
            (
                "typing in the source",
                text.find(": 1").unwrap() + 4,
                0,
                "2",
            ),
            ("typing before both", 0, 0, "intro "),
            ("a line before both", 0, 0, "\n"),
            (
                "the word is broken",
                text.find("mermai\n").unwrap() + 8,
                1,
                "",
            ),
            (
                "the list's is broken",
                text.rfind("mermaid").unwrap() + 8,
                1,
                "",
            ),
            ("and mended", text.rfind("mermaid").unwrap() + 8, 0, "m"),
        ];
        for (what, at, remove, put) in edits {
            with(w, &mut vcx, |e| {
                e.diagrams();
                assert!(e.replace_range(at..at + remove, put, true), "{what}");
                let fast = seen(e);
                e.live.reset();
                assert_eq!(fast, seen(e), "{what}: {:?}", e.buffer.text());
            });
        }
    }

    #[gpui_kit::test]
    fn a_click_on_a_picture_puts_the_caret_in_its_source(cx: &mut TestAppContext) {
        let text = doc(FLOW);
        let (w, mut vcx) = editor(cx, &text, ViewMode::Live);
        let at = with(w, &mut vcx, |e| {
            let y = e.geometry_rc().y_of(2) + LINE_H + PAD + 10.0;
            let l = e.view.layout.as_ref().unwrap();
            point(l.text_left + px(20.), l.bounds.top() + px(crate::PAD + y))
        });
        vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        // The source is now under the pointer: moving it selects nothing.
        vcx.simulate_mouse_move(
            at + point(px(3.), px(40.)),
            MouseButton::Left,
            Modifiers::none(),
        );
        vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        with(w, &mut vcx, |e| {
            assert_eq!(e.view.caret, text.find("flowchart").unwrap());
            assert!(e.sel().is_empty());
            assert!(!e.diagram_looks()[0].hidden);
        });
    }

    /// Up and Down step into a hidden Diagram's source, not over it.
    #[gpui_kit::test]
    fn arrows_move_into_a_diagram(cx: &mut TestAppContext) {
        let text = doc(FLOW);
        let (w, mut vcx) = editor(cx, &text, ViewMode::Live);
        w.update(&mut vcx, |e, window, _| {
            e.move_to(text.find("\n```").unwrap(), false, false);
            e.vertical(1, false, window);
            assert_eq!(e.buffer.line_of(e.view.caret), 2);
            assert!(!e.diagram_looks()[0].hidden);
            e.move_to(text.find("\nend").unwrap(), false, false);
            assert!(e.diagram_looks()[0].hidden);
            e.vertical(-1, false, window);
            assert_eq!(e.buffer.line_of(e.view.caret), 5);
            assert!(!e.diagram_looks()[0].hidden);
        })
        .unwrap();
    }

    /// Only Diagrams near the view are drawn; the others show their source
    /// until they come near.
    #[gpui_kit::test]
    fn diagrams_far_from_view_are_not_drawn(cx: &mut TestAppContext) {
        let many: String = (0..40)
            .map(|i| {
                format!(
                    "```mermaid\npie\n  \"a\" : {}\n```\n{}",
                    i + 1,
                    "\n".repeat(60)
                )
            })
            .collect();
        let (w, mut vcx) = editor(cx, &format!("top\n\n{many}"), ViewMode::Live);
        let first = runs(&mut vcx);
        assert!((1..10).contains(&first), "{first}");
        with(w, &mut vcx, |e| {
            assert!(e.diagram_looks()[0].hidden);
            assert!(!e.diagram_looks()[39].hidden);
            e.move_to(e.buffer.len_bytes(), false, false);
        });
        settle(w, &mut vcx);
        with(w, &mut vcx, |e| assert!(e.diagram_looks()[39].hidden));
        assert!(runs(&mut vcx) < 20);
    }

    #[gpui_kit::test]
    fn another_appearance_draws_it_again(cx: &mut TestAppContext) {
        let (w, mut vcx) = editor(cx, &doc(FLOW), ViewMode::Live);
        let svg = |e: &mut Editor| {
            e.diagram_looks()[0]
                .picture
                .clone()
                .unwrap()
                .diagram
                .svg
                .clone()
        };
        let light = with(w, &mut vcx, svg);
        crate::appearance::set_for_tests(Appearance::Dark);
        with(w, &mut vcx, |e| {
            assert!(e.diagram_looks()[0].hidden, "no flash of source")
        });
        settle(w, &mut vcx);
        let dark = with(w, &mut vcx, svg);
        crate::appearance::set_for_tests(Appearance::Light);
        assert_ne!(light, dark);
        assert_eq!(with(w, &mut vcx, svg), light, "kept");
    }

    #[gpui_kit::test]
    fn a_diagram_copies_as_png_and_svg(cx: &mut TestAppContext) {
        // Linux's Notice about pictures is drawn with gpui-kit's Theme.
        crate::ribbon::init_for_tests(cx);
        let text = doc(FLOW);
        let (w, mut vcx) = editor(cx, &text, ViewMode::Live);
        let at = text.find("A[").unwrap();
        let copy = |vcx: &mut VisualTestContext, at, to| {
            let did = w
                .update(vcx, |e, _, cx| e.copy_diagram(at, to, cx))
                .unwrap();
            vcx.run_until_parked();
            did
        };
        assert!(!copy(&mut vcx, 0, CopyAs::Svg), "outside it, nothing");
        assert!(copy(&mut vcx, at, CopyAs::Svg));
        let svg = vcx.read_from_clipboard().and_then(|c| c.text()).unwrap();
        assert!(svg.starts_with("<svg") && svg.contains("Start"));
        assert!(copy(&mut vcx, at, CopyAs::Png));
        let item = vcx.read_from_clipboard().unwrap();
        let ClipboardEntry::Image(png) = &item.entries()[0] else {
            panic!("no picture");
        };
        let img = image::load_from_memory(&png.bytes).unwrap().into_rgba8();
        let d = with(w, &mut vcx, |e| e.diagram_at(at).unwrap().1);
        assert!((img.width() as f32 - d.diagram.width * 2.0).abs() <= 1.0);
        let bg = Appearance::Light.palette().code_block_bg;
        assert_eq!(f32::from(img.get_pixel(0, 0)[0]) / 255.0, bg.r);
        with(w, &mut vcx, |e| {
            assert_eq!((e.view.caret, e.buffer.is_dirty()), (0, false));
        });
    }

    /// The header row's menu keeps the keyboard its opening click gave it:
    /// Escape closes it and gives the keyboard back.
    #[gpui_kit::test]
    fn the_menu_opens_with_the_keyboard_and_escape_closes_it(cx: &mut TestAppContext) {
        crate::ribbon::init_for_tests(cx);
        let (w, mut vcx) = editor(cx, &doc(FLOW), ViewMode::Live);
        let header = with(w, &mut vcx, |e| {
            let y = e.geometry_rc().y_of(2) + LINE_H / 2.0;
            let l = e.view.layout.as_ref().unwrap();
            point(l.text_left + px(60.), l.bounds.top() + px(crate::PAD + y))
        });
        vcx.simulate_mouse_move(header, None, Modifiers::none());
        settle(w, &mut vcx);
        let button = with(w, &mut vcx, |e| {
            let l = e.view.layout.as_ref().unwrap();
            l.code_boxes.iter().find_map(|b| b.menu).unwrap().center()
        });
        vcx.simulate_click(button, Modifiers::none());
        vcx.run_until_parked();
        let focused = |vcx: &mut VisualTestContext| {
            w.update(vcx, |e, window, _| e.view.focus.is_focused(window))
                .unwrap()
        };
        assert!(with(w, &mut vcx, |e| e.open_menu.is_some()));
        assert!(!focused(&mut vcx));
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert!(with(w, &mut vcx, |e| e.open_menu.is_none()));
        assert!(focused(&mut vcx));
    }

    /// A right click on a Diagram, picture or header row, opens its menu
    /// and leaves the caret, so its source stays hidden.
    #[gpui_kit::test]
    fn a_right_click_opens_the_menu_and_keeps_the_caret(cx: &mut TestAppContext) {
        crate::ribbon::init_for_tests(cx);
        let (w, mut vcx) = editor(cx, &doc(FLOW), ViewMode::Live);
        let header = with(w, &mut vcx, |e| {
            let y = e.geometry_rc().y_of(2) + LINE_H / 2.0;
            let l = e.view.layout.as_ref().unwrap();
            point(l.text_left + px(60.), l.bounds.top() + px(crate::PAD + y))
        });
        let picture = header + point(px(0.), px(LINE_H * 1.5));
        for p in [header, picture] {
            vcx.simulate_mouse_down(p, gpui_kit::MouseButton::Right, Modifiers::none());
            vcx.run_until_parked();
            with(w, &mut vcx, |e| {
                assert!(e.open_menu.is_some());
                assert_eq!(e.view.caret, 0);
                assert_eq!(e.hidden_diagram_block(p), Some(e.buffer.line_start(2)));
            });
            vcx.simulate_keystrokes("escape");
            vcx.run_until_parked();
        }
    }

    /// Neon: Open Diagram from the Diagram's menu leaves the keyboard in
    /// the dialog, not the Document behind it, and Escape gives it back.
    #[gpui_kit::test]
    fn open_diagram_from_its_menu_keeps_the_keyboard(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::AppContext as _;
        crate::ribbon::init_for_tests(cx);
        let text = doc(FLOW);
        let mut editor = None;
        let w = cx.add_window(|window, cx| {
            let e = cx.new(|cx| {
                let mut e = Editor::open(None, cx.focus_handle());
                e.buffer = Buffer::open(text.as_bytes()).unwrap();
                e.live.reset();
                e
            });
            editor = Some(e.clone());
            gpui_kit::base::Root::new(e, window, cx)
        });
        let e = editor.unwrap();
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        for _ in 0..3 {
            e.update(&mut vcx, |_, cx| cx.notify());
            vcx.run_until_parked();
            vcx.executor().advance_clock(PAUSE * 2);
            vcx.run_until_parked();
        }
        assert!(e.update(&mut vcx, |e, _| e
            .diagram_at(e.buffer.line_start(2))
            .is_some()));
        vcx.update(|window, cx| {
            e.update(cx, |e, cx| {
                window.focus(&e.view.focus, cx);
                let block = e.buffer.line_start(2);
                e.open_diagram_menu(block, point(px(100.), px(100.)), window, cx);
            })
        });
        vcx.run_until_parked();
        // Its first item.
        vcx.simulate_keystrokes("down enter");
        vcx.run_until_parked();
        let focused = |vcx: &mut VisualTestContext| {
            vcx.update(|window, cx| e.read(cx).view.focus.is_focused(window))
        };
        assert!(vcx.update(|window, cx| window.has_active_dialog(cx)));
        assert!(e.read_with(&vcx, |e, _| e.open_menu.is_none()));
        assert!(!focused(&mut vcx));
        vcx.simulate_keystrokes("= x");
        vcx.run_until_parked();
        assert_eq!(e.read_with(&vcx, |e, _| e.buffer.text()), text);
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert!(!vcx.update(|window, cx| window.has_active_dialog(cx)));
        assert!(focused(&mut vcx));
    }

    /// The Open button beside Copy opens the dialog, with the keyboard in it.
    #[gpui_kit::test]
    fn the_open_button_opens_the_diagram(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::AppContext as _;
        crate::ribbon::init_for_tests(cx);
        let text = doc(FLOW);
        let mut editor = None;
        let w = cx.add_window(|window, cx| {
            let e = cx.new(|cx| {
                let mut e = Editor::open(None, cx.focus_handle());
                e.buffer = Buffer::open(text.as_bytes()).unwrap();
                e.live.reset();
                e
            });
            editor = Some(e.clone());
            gpui_kit::base::Root::new(e, window, cx)
        });
        let e = editor.unwrap();
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        for _ in 0..3 {
            e.update(&mut vcx, |_, cx| cx.notify());
            vcx.run_until_parked();
            vcx.executor().advance_clock(PAUSE * 2);
            vcx.run_until_parked();
        }
        let open = e.read_with(&vcx, |e, _| {
            let l = e.view.layout.as_ref().unwrap();
            let b = l.code_boxes.iter().find_map(|b| b.open);
            b.expect("the Open button").center()
        });
        vcx.simulate_mouse_move(open, None, Modifiers::none());
        vcx.simulate_click(open, Modifiers::none());
        vcx.run_until_parked();
        assert!(vcx.update(|window, cx| window.has_active_dialog(cx)));
        assert!(!vcx.update(|window, cx| e.read(cx).view.focus.is_focused(window)));
        assert_eq!(e.read_with(&vcx, |e, _| e.buffer.text()), text);
    }

    /// Reading Mode: following the caret into a hidden source (Find does)
    /// shows the Diagram.
    #[gpui_kit::test]
    fn a_match_in_hidden_source_scrolls_to_the_diagram(cx: &mut TestAppContext) {
        let text = format!("{}{}", "line\n\n".repeat(100), doc(FLOW));
        let (w, mut vcx) = editor(cx, &text, ViewMode::Reading);
        let at = text.find("B[End]").unwrap();
        for _ in 0..2 {
            w.update(&mut vcx, |e, _, cx| {
                e.move_to(at, false, false);
                cx.notify();
            })
            .unwrap();
            settle(w, &mut vcx);
        }
        with(w, &mut vcx, |e| {
            let l = e.diagram_looks().remove(0);
            assert!(l.hidden);
            let y = px(e.geometry_rc().y_of(l.lines.start));
            let view = e.view.layout.as_ref().unwrap().bounds.size.height;
            assert!(e.view.scroll_y <= y + px(crate::PAD));
            // All of it, not only its header row.
            let end = y + px(e.geometry_rc().height(l.lines.start) + crate::PAD);
            assert!(
                end <= e.view.scroll_y + view,
                "{end:?} {:?} {view:?}",
                e.view.scroll_y
            );
        });
    }

    /// The Insert tab's Diagrams are drawn as they are inserted, in the
    /// Document's line ending, and one undo step takes them away.
    #[gpui_kit::test]
    fn every_starter_is_a_diagram(cx: &mut TestAppContext) {
        for (name, source) in crate::insert::DIAGRAMS {
            let (w, mut vcx) = editor(cx, "a\r\n", ViewMode::Live);
            with(w, &mut vcx, |e| {
                e.move_to(1, false, false);
                assert!(e.insert_diagram(source), "{name}");
                let text = e.buffer.text();
                assert_eq!(text.matches('\n').count(), text.matches("\r\n").count());
                assert!(
                    text[e.view.caret..].starts_with(&source[..5]),
                    "{name}: {text:?}"
                );
            });
            settle(w, &mut vcx);
            with(w, &mut vcx, |e| {
                let l = e.diagram_looks().remove(0);
                assert_eq!(l.error, None, "{name}");
                assert!(l.picture.is_some() && !l.hidden, "{name}");
                e.undo();
                assert_eq!(e.buffer.text(), "a\r\n", "{name}");
            });
        }
    }

    #[gpui_kit::test]
    fn assistive_technology_sees_a_named_image(cx: &mut TestAppContext) {
        let text = doc(FLOW);
        let (w, mut vcx) = editor(cx, &text, ViewMode::Live);
        with(w, &mut vcx, |e| {
            let start = text.find("```").unwrap();
            let end = text.rfind("```").unwrap() + 3;
            let want = (
                start..end,
                "Diagram (flowchart)".to_string(),
                FLOW.to_string(),
            );
            assert_eq!(e.diagram_names(), [want]);
            e.move_to(start, false, false);
            assert!(
                e.diagram_names().is_empty(),
                "its source shows: a code block"
            );
        });
    }

    #[test]
    fn the_word_is_found_in_any_case_and_alone() {
        for (text, has) in [
            ("```mermaid", true),
            ("MerMaid", true),
            ("mermai d", false),
            ("", false),
            ("mmermaid", true),
        ] {
            assert_eq!(names_mermaid(text.bytes()), has, "{text}");
        }
    }
}
