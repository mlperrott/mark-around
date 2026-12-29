//! The app-wide image store: what is known about each image (its size,
//! its pixels, or why it failed), read and decoded off the UI thread, and
//! kept in memory under a byte budget (PRD 3).
//!
//! A local image is first sniffed (its header only, for its size, so its
//! placeholder has its final height) and decoded once it is drawn. A
//! remote image is fetched and decoded in one go, and only when asked for
//! its pixels, which the Editor does only after the user's consent
//! (`consent.rs`). Decoded pixels are downsampled to fit `MAX_W` x
//! `MAX_H`; a local image that was downsampled, and every remote one's
//! bytes, are kept in the disk cache (`cache.rs`).
//!
//! The store is shared (`Rc`) on the UI thread, so the Editor's geometry
//! can read sizes without a GPUI context. Work runs on the background
//! executor; when it finishes, every window is redrawn, and Editors lay
//! out again if an image's size changed.

use super::cache::DiskCache;
use super::consent::ConsentStore;
use super::contain::contain;
use super::fetch::Fetch;
use super::source::ImageSource;
use gpui_kit::{App, AsyncApp, BackgroundExecutor, ForegroundExecutor, Global, RenderImage};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::io::{Cursor, Read as _};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Decoded pixels kept in memory, at most. PRD 3 gives one Document 80 MB
/// in all; images come on top of the text, and their pixels are what is
/// evicted first.
pub(crate) const MEM_CAP: usize = 16 * 1024 * 1024;
/// Pixels drawn this recently are never evicted, or images on screen
/// together larger than `MEM_CAP` would evict each other in turn.
const IN_USE: Duration = Duration::from_secs(2);
/// Entries (sizes and errors included) kept, at most.
const MAX_ENTRIES: usize = 4096;
/// The most decoded pixels across and down: a wide text column on a 2x
/// display, and the tallest an image is drawn (`super::MAX_H`) at 2x.
pub(crate) const MAX_W: u32 = 2048;
pub(crate) const MAX_H: u32 = 1600;
/// Local files larger than this are not read (nor copied, `attach/files.rs`).
pub(crate) const MAX_FILE: u64 = 64 * 1024 * 1024;
/// The most memory one decode may take: a raster image whose RGBA pixels
/// would need more fails from its header, before any is allocated.
pub(crate) const MAX_ALLOC: u64 = 256 * 1024 * 1024;
/// The widest and tallest raster image decoded, in pixels.
pub(crate) const MAX_SIDE: u32 = 16384;
/// The most header reads, and the most decodes (fetches included), in
/// flight at once; the rest wait their turn. Each decode may hold up to
/// `MAX_ALLOC`.
const MAX_SNIFFS: usize = 8;
const MAX_DECODES: usize = 3;
/// How much of a file is read for its header.
const HEAD: u64 = 64 * 1024;

/// An image's own size, in pixels; for an SVG, in CSS pixels, which are
/// drawn as logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Size {
    pub w: u32,
    pub h: u32,
    pub vector: bool,
}

/// What is known about an image.
#[derive(Debug, Clone)]
pub(crate) enum Status {
    /// Being read; its size once its header is.
    Loading(Option<Size>),
    Ready {
        image: Arc<RenderImage>,
        size: Size,
    },
    Failed(String),
}

impl Status {
    /// The image's own size, if known.
    pub(crate) fn size(&self) -> Option<Size> {
        match self {
            Status::Loading(s) => *s,
            Status::Ready { size, .. } => Some(*size),
            Status::Failed(_) => None,
        }
    }
}

struct Slot {
    status: Status,
    /// When it was last asked for, for evicting entries.
    used: Instant,
    /// When its pixels were last asked for (it was on screen), for
    /// evicting pixels. Sizes are asked for every layout, on screen or
    /// not, so `used` would keep every image's pixels.
    drawn: Instant,
    /// Work in flight: a sniff, or a decode (or fetch).
    busy: bool,
    /// Pixels were asked for: decode when the sniff finishes.
    wanted: bool,
}

#[derive(Default)]
struct Inner {
    slots: HashMap<ImageSource, Slot>,
    /// Bytes of decoded pixels held.
    mem: usize,
    /// Work waiting for a turn, and work in flight: `[sniffs, decodes]`.
    queued: [VecDeque<ImageSource>; 2],
    running: [usize; 2],
}

pub(crate) struct ImageStore {
    inner: RefCell<Inner>,
    disk: Arc<DiskCache>,
    fetch: Arc<dyn Fetch>,
    bg: BackgroundExecutor,
    fg: ForegroundExecutor,
    app: AsyncApp,
    /// The user's "always" answers about remote images.
    pub(crate) consent: RefCell<ConsentStore>,
    /// Remote fetches started, for tests that nothing is fetched before
    /// consent.
    #[cfg(test)]
    pub(crate) fetches: std::cell::Cell<usize>,
}

struct StoreGlobal(Rc<ImageStore>);
impl Global for StoreGlobal {}

impl ImageStore {
    fn new(disk: DiskCache, fetch: Arc<dyn Fetch>, consent: ConsentStore, cx: &App) -> Self {
        Self {
            inner: RefCell::default(),
            disk: Arc::new(disk),
            fetch,
            bg: cx.background_executor().clone(),
            fg: cx.foreground_executor().clone(),
            app: cx.to_async(),
            consent: RefCell::new(consent),
            #[cfg(test)]
            fetches: std::cell::Cell::new(0),
        }
    }

    /// The app's store, made on first use. A consent file that cannot be
    /// read is reported on stderr; nothing remote loads until the user
    /// answers again.
    pub(crate) fn global(cx: &mut App) -> Rc<ImageStore> {
        if let Some(g) = cx.try_global::<StoreGlobal>() {
            return g.0.clone();
        }
        let disk = DiskCache::new(super::cache::default_dir(), super::cache::DISK_CAP);
        let (consent, err) = ConsentStore::load(super::consent::default_path());
        if let Some(e) = err {
            eprintln!("MarkAround: cannot read the remote image settings: {e}");
        }
        let store = Rc::new(ImageStore::new(
            disk,
            Arc::new(super::fetch::Http),
            consent,
            cx,
        ));
        cx.set_global(StoreGlobal(store.clone()));
        store
    }

    /// Use this store app-wide (tests: a fake fetcher, a temporary cache).
    #[cfg(test)]
    pub(crate) fn install(
        disk: DiskCache,
        fetch: Arc<dyn Fetch>,
        consent: ConsentStore,
        cx: &mut App,
    ) -> Rc<ImageStore> {
        let store = Rc::new(ImageStore::new(disk, fetch, consent, cx));
        cx.set_global(StoreGlobal(store.clone()));
        store
    }

    /// What is known about `src`, starting work on it if needed:
    /// `pixels` asks for it to be decoded, not just sized. Never call this
    /// for a remote image the user has not allowed: a remote image is
    /// fetched when its pixels are asked for.
    pub(crate) fn status(self: &Rc<Self>, src: &ImageSource, pixels: bool) -> Status {
        if let ImageSource::Invalid(why) = src {
            return Status::Failed(why.clone());
        }
        let now = Instant::now();
        let mut inner = self.inner.borrow_mut();
        if !inner.slots.contains_key(src) {
            if inner.slots.len() >= MAX_ENTRIES {
                let mut dropped = vec![];
                inner.evict_entries(&mut dropped);
                self.drop_images(dropped);
            }
            inner.slots.insert(
                src.clone(),
                Slot {
                    status: Status::Loading(None),
                    used: now,
                    drawn: now,
                    busy: false,
                    wanted: false,
                },
            );
        }
        let Some(slot) = inner.slots.get_mut(src) else {
            return Status::Loading(None);
        };
        slot.used = now;
        if pixels {
            slot.drawn = now;
        }
        slot.wanted |= pixels;
        let start = match (&slot.status, slot.busy) {
            (_, true) | (Status::Ready { .. } | Status::Failed(_), _) => None,
            // A remote image is fetched only for its pixels.
            (Status::Loading(_), _) if matches!(src, ImageSource::Remote(_)) => {
                slot.wanted.then_some(true)
            }
            (Status::Loading(None), _) => Some(false),
            (Status::Loading(Some(_)), _) => slot.wanted.then_some(true),
        };
        let status = slot.status.clone();
        if let Some(decode) = start {
            slot.busy = true;
            inner.queued[usize::from(decode)].push_back(src.clone());
            drop(inner);
            self.pump();
        }
        status
    }

    /// Start queued work while there is room for it.
    fn pump(self: &Rc<Self>) {
        for (decode, cap) in [(false, MAX_SNIFFS), (true, MAX_DECODES)] {
            let k = usize::from(decode);
            loop {
                let src = {
                    let mut inner = self.inner.borrow_mut();
                    if inner.running[k] >= cap {
                        break;
                    }
                    let Some(src) = inner.queued[k].pop_front() else {
                        break;
                    };
                    inner.running[k] += 1;
                    src
                };
                self.start(src, decode);
            }
        }
    }

    /// Give GPUI back the textures of evicted pixels. Not now: this may
    /// run while the app is being updated (a paint).
    fn drop_images(&self, dropped: Vec<Arc<RenderImage>>) {
        if dropped.is_empty() {
            return;
        }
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

    fn start(self: &Rc<Self>, src: ImageSource, decode: bool) {
        #[cfg(test)]
        if decode && matches!(src, ImageSource::Remote(_)) {
            self.fetches.set(self.fetches.get() + 1);
        }
        let (disk, fetch) = (self.disk.clone(), self.fetch.clone());
        let work_src = src.clone();
        let task = self.bg.spawn(async move {
            if decode {
                Work::Decoded(load(&work_src, &disk, &*fetch))
            } else {
                Work::Sized(match &work_src {
                    ImageSource::Local(p) => sniff_file(p),
                    _ => Err("not a local file".into()),
                })
            }
        });
        let me = Rc::downgrade(self);
        self.fg
            .spawn(async move {
                let work = task.await;
                let Some(me) = me.upgrade() else { return };
                let mut dropped = vec![];
                {
                    let mut inner = me.inner.borrow_mut();
                    inner.running[usize::from(decode)] -= 1;
                    if inner.finish(&src, work, &mut dropped) {
                        inner.queued[1].push_back(src);
                    }
                }
                me.pump();
                me.app.update(|cx| {
                    for image in dropped {
                        cx.drop_image(image, None);
                    }
                    cx.refresh_windows();
                });
            })
            .detach();
    }
}

impl Inner {
    /// Record finished work; true if the image should now be decoded.
    fn finish(
        &mut self,
        src: &ImageSource,
        work: Work,
        dropped: &mut Vec<Arc<RenderImage>>,
    ) -> bool {
        let Some(slot) = self.slots.get_mut(src) else {
            return false;
        };
        slot.busy = false;
        let mut decode_next = false;
        match work {
            Work::Sized(Ok(size)) => {
                slot.status = Status::Loading(Some(size));
                decode_next = slot.wanted;
                slot.busy = decode_next;
            }
            Work::Sized(Err(e)) | Work::Decoded(Err(e)) => slot.status = Status::Failed(e),
            Work::Decoded(Ok((image, size))) => {
                self.mem += bytes_of(&image);
                slot.status = Status::Ready { image, size };
            }
        }
        self.evict_pixels(dropped);
        decode_next
    }

    /// Drop the least recently used pixels not drawn just now until the
    /// rest fit `MEM_CAP`. Their sizes are kept, so layout does not
    /// change; they are decoded again when next drawn.
    fn evict_pixels(&mut self, dropped: &mut Vec<Arc<RenderImage>>) {
        let now = Instant::now();
        while self.mem > MEM_CAP {
            let oldest = self
                .slots
                .iter()
                .filter(|(_, s)| matches!(s.status, Status::Ready { .. }))
                .filter(|(_, s)| now.duration_since(s.drawn) >= IN_USE)
                .min_by_key(|(_, s)| s.drawn)
                .map(|(k, _)| k.clone());
            let Some(slot) = oldest.and_then(|k| self.slots.get_mut(&k)) else {
                break;
            };
            let size = slot.status.size();
            let old = std::mem::replace(&mut slot.status, Status::Loading(size));
            slot.wanted = false;
            if let Status::Ready { image, .. } = old {
                self.mem = self.mem.saturating_sub(bytes_of(&image));
                dropped.push(image);
            }
        }
    }

    /// Forget the least recently used half of the entries.
    fn evict_entries(&mut self, dropped: &mut Vec<Arc<RenderImage>>) {
        let mut by_use: Vec<(Instant, ImageSource)> = self
            .slots
            .iter()
            .filter(|(_, s)| !s.busy)
            .map(|(k, s)| (s.used, k.clone()))
            .collect();
        by_use.sort_by_key(|e| e.0);
        for (_, k) in by_use.into_iter().take(MAX_ENTRIES / 2) {
            if let Some(Slot {
                status: Status::Ready { image, .. },
                ..
            }) = self.slots.remove(&k)
            {
                self.mem = self.mem.saturating_sub(bytes_of(&image));
                dropped.push(image);
            }
        }
    }
}

enum Work {
    Sized(Result<Size, String>),
    Decoded(Result<(Arc<RenderImage>, Size), String>),
}

fn bytes_of(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .filter_map(|i| image.as_bytes(i))
        .map(<[u8]>::len)
        .sum()
}

/// An SVG, by its first bytes.
fn is_svg(bytes: &[u8]) -> bool {
    let head = String::from_utf8_lossy(bytes.get(..bytes.len().min(1024)).unwrap_or(bytes));
    let head = head.trim_start_matches('\u{feff}').trim_start();
    head.starts_with("<svg")
        || (head.starts_with("<?xml") || head.starts_with("<!")) && head.contains("<svg")
}

/// An image's size from the start of its bytes: the header of a raster
/// image, or an SVG's own size.
pub(crate) fn sniff(bytes: &[u8]) -> Result<Size, String> {
    if is_svg(bytes) {
        return Ok(svg_size(&svg_tree(bytes)?));
    }
    contain(|| raster_size(bytes).map_err(describe))
}

/// A reader of the raster image `bytes`, if it is of a format shown. The
/// other formats GPUI builds the decoders of are refused: OpenEXR's runs
/// threads of its own, where `contain` can't catch a panic.
fn raster(bytes: &[u8]) -> Result<image::ImageReader<Cursor<&[u8]>>, image::ImageError> {
    use image::error::{ImageFormatHint, UnsupportedError};
    use image::ImageFormat as F;
    let reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    match reader.format() {
        Some(F::Png | F::Jpeg | F::Gif | F::WebP | F::Bmp | F::Tiff | F::Ico) => Ok(reader),
        other => Err(image::ImageError::Unsupported(UnsupportedError::from(
            other.map_or(ImageFormatHint::Unknown, ImageFormatHint::Exact),
        ))),
    }
}

fn raster_size(bytes: &[u8]) -> Result<Size, image::ImageError> {
    let (w, h) = raster(bytes)?.into_dimensions()?;
    Ok(Size {
        w,
        h,
        vector: false,
    })
}

/// The size of the image file at `path`, reading as little as its format
/// needs (an SVG is read whole: it is text, and small).
fn sniff_file(path: &Path) -> Result<Size, String> {
    let f = open(path)?;
    let mut head = vec![];
    f.take(HEAD)
        .read_to_end(&mut head)
        .map_err(|e| e.to_string())?;
    if is_svg(&head) {
        return sniff(&read(path)?);
    }
    match contain(|| Ok(raster_size(&head)))? {
        Ok(s) => Ok(s),
        // More of the file cannot help: its format is not one we read, or
        // the head was all of it.
        Err(e @ image::ImageError::Unsupported(_)) => Err(describe(e)),
        Err(e) if (head.len() as u64) < HEAD => Err(describe(e)),
        // The size is further in (a JPEG with a large preamble).
        Err(_) => sniff(&read(path)?),
    }
}

/// Open a regular file of at most `MAX_FILE` bytes. Its metadata is read
/// first: opening a FIFO or a device could block, or read forever.
fn open(path: &Path) -> Result<std::fs::File, String> {
    let why = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => "not found".to_string(),
        std::io::ErrorKind::PermissionDenied => "not readable".to_string(),
        _ => e.to_string(),
    };
    let m = std::fs::metadata(path).map_err(why)?;
    if !m.is_file() {
        return Err("not a file".into());
    }
    if m.len() > MAX_FILE {
        return Err("too large".into());
    }
    std::fs::File::open(path).map_err(why)
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let mut bytes = vec![];
    open(path)?
        .take(MAX_FILE)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

fn describe(e: image::ImageError) -> String {
    match e {
        image::ImageError::Unsupported(_) => "not a supported image format".into(),
        e => format!("cannot be read: {e}"),
    }
}

fn svg_tree(bytes: &[u8]) -> Result<resvg::usvg::Tree, String> {
    use resvg::usvg::{ImageHrefResolver, Options};
    // An SVG image is drawn alone: its own `<image>` elements are not
    // loaded. The default resolver would read any path they name (on
    // Windows, `\\host\share` connects to that host) and decode
    // nested images and `data:` URLs without a size limit.
    let image_href_resolver = ImageHrefResolver {
        resolve_data: Box::new(|_, _, _| None),
        resolve_string: Box::new(|_, _| None),
    };
    let options = Options {
        // The system's fonts, for SVG text: read on first use, off the UI
        // thread, as all of this is.
        fontdb: crate::diagrams::fonts().database().clone(),
        image_href_resolver,
        ..Options::default()
    };
    contain(|| {
        resvg::usvg::Tree::from_data(bytes, &options).map_err(|e| format!("cannot be read: {e}"))
    })
}

fn svg_size(t: &resvg::usvg::Tree) -> Size {
    let s = t.size();
    Size {
        w: (s.width().ceil() as u32).max(1),
        h: (s.height().ceil() as u32).max(1),
        vector: true,
    }
}

/// Read, fetch or take from the disk cache, then decode.
fn load(
    src: &ImageSource,
    disk: &DiskCache,
    fetch: &dyn Fetch,
) -> Result<(Arc<RenderImage>, Size), String> {
    match src {
        ImageSource::Local(path) => {
            let m = std::fs::metadata(path).map_err(|_| "not found".to_string())?;
            let stamp = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            // The file's size and time are in the key: an edited image is
            // not read from the cache.
            let key = format!("local:{}:{}:{stamp}", path.display(), m.len());
            if let Some(done) = disk
                .get(&key)
                .and_then(|c| contain(|| Ok(cached_downsample(&c))).ok().flatten())
            {
                return Ok(done);
            }
            let bytes = read(path)?;
            let (rgba, size, shrunk) = decode(&bytes)?;
            if shrunk {
                // Keep the small copy, with the original size in front.
                let mut png = Vec::new();
                let done = contain(|| {
                    image::DynamicImage::ImageRgba8(rgba.clone())
                        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                        .map_err(|e| e.to_string())
                });
                if done.is_ok() {
                    let mut entry = Vec::with_capacity(png.len() + 8);
                    entry.extend_from_slice(&size.w.to_le_bytes());
                    entry.extend_from_slice(&size.h.to_le_bytes());
                    entry.extend_from_slice(&png);
                    // Best effort: without it, the image is decoded again.
                    disk.put(&key, &entry).ok();
                }
            }
            Ok((to_render(rgba), size))
        }
        ImageSource::Remote(url) => {
            let key = format!("remote:{url}");
            let (bytes, fetched) = match disk.get(&key) {
                Some(b) => (b, false),
                None => (fetch.get(url)?, true),
            };
            let (rgba, size, _) = decode(&bytes)?;
            if fetched {
                // Only bytes that decode are kept. Best effort: without
                // them, the image is fetched again.
                disk.put(&key, &bytes).ok();
            }
            Ok((to_render(rgba), size))
        }
        ImageSource::Invalid(why) => Err(why.clone()),
    }
}

/// A downsampled copy from the disk cache: the original size, then PNG.
fn cached_downsample(entry: &[u8]) -> Option<(Arc<RenderImage>, Size)> {
    let w = u32::from_le_bytes(entry.get(0..4)?.try_into().ok()?);
    let h = u32::from_le_bytes(entry.get(4..8)?.try_into().ok()?);
    let png = Cursor::new(entry.get(8..)?);
    let mut reader = image::ImageReader::with_format(png, image::ImageFormat::Png);
    reader.limits(cached_limits());
    let img = reader.decode().ok()?;
    let size = Size {
        w,
        h,
        vector: false,
    };
    Some((to_render(img.into_rgba8()), size))
}

/// The limits for a copy this app made: no larger than it makes them, or
/// what is in the cache is not one.
fn cached_limits() -> image::Limits {
    let mut limits = decode_limits();
    limits.max_image_width = Some(MAX_W);
    limits.max_image_height = Some(MAX_H);
    limits
}

/// Decode an image (a GIF's or WebP's first frame), downsampled to fit
/// `MAX_W` x `MAX_H`: (straight-alpha RGBA, its own size, whether it was
/// downsampled).
pub(crate) fn decode(bytes: &[u8]) -> Result<(image::RgbaImage, Size, bool), String> {
    if is_svg(bytes) {
        let tree = svg_tree(bytes)?;
        return contain(|| draw_svg(&tree)).map(|(img, size)| (img, size, false));
    }
    contain(|| decode_raster(bytes))
}

fn draw_svg(tree: &resvg::usvg::Tree) -> Result<(image::RgbaImage, Size), String> {
    let size = svg_size(tree);
    // Rasterized at 2x for sharp lines on high-density displays.
    let scale = 2.0f32
        .min(MAX_W as f32 / size.w as f32)
        .min(MAX_H as f32 / size.h as f32);
    let (w, h) = (
        ((size.w as f32 * scale).round() as u32).max(1),
        ((size.h as f32 * scale).round() as u32).max(1),
    );
    let mut pixmap =
        resvg::tiny_skia::Pixmap::new(w, h).ok_or_else(|| "cannot be drawn".to_string())?;
    let ts = resvg::tiny_skia::Transform::from_scale(
        w as f32 / tree.size().width(),
        h as f32 / tree.size().height(),
    );
    resvg::render(tree, ts, &mut pixmap.as_mut());
    let rgba = pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    let img = image::RgbaImage::from_raw(w, h, rgba).ok_or("cannot be drawn")?;
    Ok((img, size))
}

fn decode_raster(bytes: &[u8]) -> Result<(image::RgbaImage, Size, bool), String> {
    #[cfg(test)]
    assert_ne!(bytes, tests::PANICS, "on purpose");
    // A huge image fails from its header instead of taking the memory.
    let head = raster_size(bytes).map_err(describe)?;
    if u64::from(head.w) * u64::from(head.h) * 4 > MAX_ALLOC {
        return Err(format!("too large to show ({} x {})", head.w, head.h));
    }
    let mut reader = raster(bytes).map_err(describe)?;
    reader.limits(decode_limits());
    let img = reader.decode().map_err(describe)?;
    let size = Size {
        w: img.width(),
        h: img.height(),
        vector: false,
    };
    let shrunk = size.w > MAX_W || size.h > MAX_H;
    let img = if shrunk {
        img.resize(MAX_W, MAX_H, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    Ok((img.into_rgba8(), size, shrunk))
}

/// The limits every raster decode runs under: `MAX_SIDE` and `MAX_ALLOC`.
pub(crate) fn decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    limits
}

/// GPUI's image: one BGRA frame.
pub(crate) fn to_render(mut rgba: image::RgbaImage) -> Arc<RenderImage> {
    for p in rgba.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// What decoding panics on.
    pub(crate) const PANICS: &[u8] = b"a decoder that panics";

    /// Neon: a decoder GPUI has built in, but this app does not ask for,
    /// runs threads whose panics are not contained.
    #[test]
    fn only_formats_shown_are_decoded() {
        let exr = b"\x76\x2f\x31\x01\x02\0\0\0 and more".as_slice();
        let refused = "not a supported image format";
        assert_eq!(sniff(exr), Err(refused.into()));
        assert_eq!(decode(exr).map(|_| ()), Err(refused.into()));
    }

    /// A PNG of `w` x `h` pixels.
    pub(crate) fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([200, 30, 30, 255]));
        let mut out = vec![];
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
            .unwrap();
        out
    }

    fn raster(w: u32, h: u32) -> Result<Size, String> {
        Ok(Size {
            w,
            h,
            vector: false,
        })
    }

    #[test]
    fn sizes_come_from_headers() {
        let p = png(321, 123);
        assert_eq!(sniff(&p), raster(321, 123));
        // The header alone is enough.
        assert_eq!(sniff(&p[..64]), raster(321, 123));
        let svg = br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"><rect width="40" height="30"/></svg>"#;
        let vector = |w, h| Ok(Size { w, h, vector: true });
        assert_eq!(sniff(svg), vector(40, 30));
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 50"/>"#;
        assert_eq!(sniff(svg), vector(100, 50));
        assert!(sniff(b"not an image at all").is_err());
        for format in [
            image::ImageFormat::Gif,
            image::ImageFormat::Jpeg,
            image::ImageFormat::WebP,
        ] {
            let mut out = vec![];
            image::DynamicImage::ImageRgb8(image::RgbImage::new(7, 9))
                .write_to(&mut Cursor::new(&mut out), format)
                .unwrap();
            assert_eq!(sniff(&out), raster(7, 9), "{format:?}");
            assert_eq!(decode(&out).unwrap().0.dimensions(), (7, 9), "{format:?}");
        }
    }

    #[test]
    fn large_images_are_downsampled() {
        let (img, size, shrunk) = decode(&png(MAX_W * 2, 10)).unwrap();
        assert_eq!((size.w, size.h), (MAX_W * 2, 10));
        assert!(shrunk);
        assert_eq!(img.width(), MAX_W);
        let (img, size, shrunk) = decode(&png(10, MAX_H + 1)).unwrap();
        assert!(shrunk && img.height() == MAX_H && size.h == MAX_H + 1);
        let (img, size, shrunk) = decode(&png(30, 20)).unwrap();
        assert_eq!(
            (img.dimensions(), size, shrunk),
            ((30, 20), raster(30, 20).unwrap(), false)
        );
        // An SVG keeps its own size, drawn at 2x.
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="30"/>"#;
        let (img, size, _) = decode(svg).unwrap();
        assert_eq!((img.dimensions(), (size.w, size.h)), ((80, 60), (40, 30)));
        assert_eq!(
            decode(b"junk").map(|_| ()),
            Err("not a supported image format".into())
        );
    }

    #[test]
    fn missing_and_odd_files_fail_with_a_reason() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            sniff_file(&dir.path().join("none.png")),
            Err("not found".into())
        );
        assert_eq!(sniff_file(dir.path()), Err("not a file".into()));
        let p = dir.path().join("a.png");
        std::fs::write(&p, png(5, 6)).unwrap();
        assert_eq!(sniff_file(&p), raster(5, 6));
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_not_opened() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("pipe.png");
        let made = std::process::Command::new("mkfifo").arg(&p).status();
        if !made.is_ok_and(|s| s.success()) {
            return; // no mkfifo here
        }
        // Opening it would block until a writer came.
        assert_eq!(sniff_file(&p), Err("not a file".into()));
        assert_eq!(read(&p), Err("not a file".into()));
    }

    #[test]
    fn an_unsupported_or_whole_head_is_not_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("junk.png");
        std::fs::write(&p, vec![b'x'; 200 * 1024]).unwrap();
        assert_eq!(sniff_file(&p), Err("not a supported image format".into()));
        // A truncated PNG: its whole file was the head.
        let p = dir.path().join("cut.png");
        std::fs::write(&p, &png(5, 6)[..20]).unwrap();
        assert!(sniff_file(&p).is_err());
    }

    /// A PNG whose header says `w` x `h`, with no pixels.
    fn png_header(w: u32, h: u32) -> Vec<u8> {
        fn crc32(bytes: &[u8]) -> u32 {
            let mut c = !0u32;
            for b in bytes {
                c ^= u32::from(*b);
                for _ in 0..8 {
                    c = if c & 1 == 1 {
                        (c >> 1) ^ 0xEDB8_8320
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        }
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = |kind: &[u8], data: &[u8]| {
            let body = [kind, data].concat();
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(&body);
            out.extend_from_slice(&crc32(&body).to_be_bytes());
        };
        chunk(
            b"IHDR",
            &[&w.to_be_bytes()[..], &h.to_be_bytes(), &[8, 6, 0, 0, 0]].concat(),
        );
        // An empty zlib stream.
        chunk(b"IDAT", &[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
        chunk(b"IEND", &[]);
        out
    }

    #[test]
    fn a_huge_image_fails_from_its_header() {
        let bytes = png_header(16000, 16000);
        assert_eq!(sniff(&bytes), raster(16000, 16000));
        let err = decode(&bytes).map(|_| ()).unwrap_err();
        assert!(err.starts_with("too large to show"), "{err}");
    }

    #[test]
    fn an_svg_does_not_load_its_own_images() {
        use std::fmt::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let red = dir.path().join("red.png");
        std::fs::write(&red, png(4, 4)).unwrap();
        let b64 = {
            // A tiny base64 encoder: the test needs no crate for it.
            const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut out = String::new();
            for chunk in png(4, 4).chunks(3) {
                let n = chunk
                    .iter()
                    .enumerate()
                    .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
                for i in 0..4 {
                    if i <= chunk.len() {
                        out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
                    } else {
                        out.push('=');
                    }
                }
            }
            out
        };
        for href in [
            format!("data:image/png;base64,{b64}"),
            red.to_string_lossy().into_owned(),
            format!("file://{}", red.display()),
        ] {
            let mut svg = String::new();
            write!(
                svg,
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="{href}" width="4" height="4"/></svg>"#
            )
            .unwrap();
            let (img, _, _) = decode(svg.as_bytes()).unwrap();
            assert!(img.pixels().all(|p| p.0[3] == 0), "{href} was not loaded");
        }
    }

    #[test]
    fn only_remote_bytes_that_decode_are_cached() {
        struct Answer(Vec<u8>);
        impl Fetch for Answer {
            fn get(&self, _: &str) -> Result<Vec<u8>, String> {
                Ok(self.0.clone())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let disk = DiskCache::new(dir.path().to_path_buf(), 1 << 20);
        let src = |u: &str| ImageSource::Remote(u.into());
        let junk = Answer(b"<html>not found</html>".to_vec());
        assert!(load(&src("https://e.com/a.png"), &disk, &junk).is_err());
        assert_eq!(disk.get("remote:https://e.com/a.png"), None);
        let ok = Answer(png(3, 2));
        assert!(load(&src("https://e.com/b.png"), &disk, &ok).is_ok());
        assert!(disk.get("remote:https://e.com/b.png").is_some());
    }

    /// A cache entry larger than any copy made is not decoded.
    #[test]
    fn a_cached_copy_is_held_to_its_size() {
        let entry = |w, h| [&[9, 0, 0, 0, 7, 0, 0, 0][..], &png(w, h)].concat();
        let (image, size) = cached_downsample(&entry(MAX_W, 3)).unwrap();
        assert_eq!(
            (image.size(0).width.0, size.w, size.h),
            (MAX_W as i32, 9, 7)
        );
        assert!(cached_downsample(&entry(MAX_W + 1, 3)).is_none());
        assert!(cached_downsample(&entry(3, MAX_H + 1)).is_none());
    }

    #[test]
    fn pixels_not_drawn_lately_are_evicted_though_sized() {
        let mut inner = Inner::default();
        let long_ago = Instant::now() - IN_USE * 2;
        let big = || to_render(image::RgbaImage::new(2048, 2048));
        for (i, drawn) in [long_ago, Instant::now()].into_iter().enumerate() {
            let image = big();
            inner.mem += bytes_of(&image);
            inner.slots.insert(
                ImageSource::Local(format!("/{i}.png").into()),
                Slot {
                    status: Status::Ready {
                        image,
                        size: raster(2048, 2048).unwrap(),
                    },
                    // Both were sized just now, by a layout.
                    used: Instant::now(),
                    drawn,
                    busy: false,
                    wanted: true,
                },
            );
        }
        assert!(inner.mem > MEM_CAP);
        let mut dropped = vec![];
        inner.evict_pixels(&mut dropped);
        assert_eq!(dropped.len(), 1);
        assert!(inner.mem <= MEM_CAP);
        let old = &inner.slots[&ImageSource::Local("/0.png".into())];
        assert!(
            matches!(old.status, Status::Loading(Some(_))),
            "the one not drawn lately"
        );
    }
}
