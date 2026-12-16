//! Image drag-and-drop, pasted image files and pasted images (PRD 4.6).
//!
//! Image files dropped from the OS file manager onto the canvas become
//! Markdown images at the drop point; image files on the clipboard (as
//! macOS Finder and Windows Explorer put copied files there) paste the
//! same way at the selection. Each image:
//!
//! - **Is one the canvas draws**: PNG, JPEG, GIF, WebP or SVG, by its
//!   extension. Other files are not inserted, and the status line says so,
//!   except that Markdown files dropped (not pasted) open as tabs.
//! - **Is copied to the attachments folder** (the PRD), unless it is
//!   already inside the Document's folder or the open Folder, where it is
//!   linked in place: a second copy beside the first helps no one. The
//!   folder is the `attachments_folder` setting, default `assets`, relative
//!   to the Document's folder unless absolute; an empty value links every
//!   image in place. A file of the same name there with the same bytes is
//!   reused; one with other bytes is never overwritten: the copy is named
//!   `name-1.png`, `name-2.png`, ...
//! - **Is linked relative to the Document's folder**, with `/` separators,
//!   when the two share a folder below the root; else by its absolute
//!   path. Characters that would end the destination or change what it
//!   names (space, `%`, `?`, `#`, `(`, `)`, `<`, `>`, `\`, `:`, and `&`,
//!   which would start an entity such as `&copy;`) are written as `%XX`,
//!   which GitHub and the canvas decode.
//! - **Has the file's name, without its extension, as alt text.**
//!
//! An Untitled Document has no folder to copy into or be relative to: its
//! images are linked in place by absolute path. Copying them on its first
//! save is out of scope.
//!
//! On an empty line each image is its own paragraph, so it is drawn as a
//! block image; elsewhere, and on an empty line of a code block, Front
//! Matter, an HTML or math block (whose blank lines are its own text), the
//! images go inline at the drop point, a space between each. All of them are one undo step that only inserts text, in
//! the Document's line ending (ADR-0002). A read-only Document and Reading
//! Mode refuse, with a status message.
//!
//! Files are read and copied off the UI thread. If the Document is edited
//! before that ends, the images go at the caret instead of the drop point,
//! which may no longer name the same place, or of the pasted-over selection
//! (also if the selection changed meanwhile); if it is saved elsewhere
//! meanwhile, they are not inserted (their links would be wrong).
//!
//! With split panes (`views.rs`) a drop or paste belongs to one view of
//! the Document: the drop caret shows only in the pane the pointer is
//! over, the images go at that pane's drop point or in place of its
//! selection, and its caret ends after them, though the user focused the
//! other pane while they were copied (the other views' carets follow the
//! inserted text). Markdown files dropped on a Document open in the pane
//! it was dropped on, which gets focus, as images dropped there do. If
//! that view closed meanwhile, the images go at the caret of the view
//! that is resident then.
//!
//! Image data on the clipboard (a screenshot, a browser's Copy Image) is
//! pasted the same way, when `paste.rs` says the image is what the paste
//! means: it is written to the attachments folder (beside the Document
//! when that setting is empty) as `pasted-YYYYMMDD-HHMMSS.png`, in local
//! time, or `-2`, `-3`, ... when that name is taken, never overwriting or
//! reusing a file, and linked with no alt text, as `![](assets/pasted-…)`.
//! PNG, JPEG, GIF and WebP are written as they are (`.png`, `.jpg`, `.gif`,
//! `.webp`); BMP and TIFF, as Windows and macOS screenshots come, are
//! re-encoded as PNG (32-bit float pixels as 16-bit). An image Live Preview
//! would not show (wider or taller than 16384 pixels, or 256 MiB of RGBA
//! pixels) is refused from its header, before any pixel is decoded, and
//! so is a file over 64 MiB, a PNG encode stopping once it passes that.
//! The file is written to a hidden name and then takes its own, off the
//! UI thread, like a copy. An Untitled Document has no folder to write
//! to: the paste is refused, with a status message, and no file is
//! written. A paste that fails, or whose image is not inserted after all
//! (the Document saved elsewhere, closed or locked meanwhile), leaves
//! neither its file nor a folder it made.

use crate::Editor;
use gpui_kit::*;
use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf, Prefix};

/// The extensions of the images the canvas draws.
pub(crate) const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "svg"];

/// The setting naming the attachments folder.
pub(crate) const FOLDER_KEY: &str = "attachments_folder";

/// The attachments folder when the setting is absent.
pub(crate) const DEFAULT_FOLDER: &str = "assets";

/// The most copies of one name tried before giving up (`name-9999.png`).
const MAX_NAMES: u32 = 10_000;

/// `p` names an image the canvas draws, by its extension.
pub(crate) fn is_image(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// Where images dropped on a Document go, as known when they are dropped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    /// The Document's folder; `None` for an Untitled Document.
    pub doc_dir: Option<PathBuf>,
    /// The Folder open in the Document's window (canonical).
    pub folder: Option<PathBuf>,
    /// Where images from elsewhere are copied; `None` links them in place.
    pub attachments: Option<PathBuf>,
}

impl Plan {
    /// The plan for the Document at `doc`, in a window with Folder
    /// `folder` open, with `setting` the attachments folder setting.
    pub(crate) fn new(doc: Option<&Path>, folder: Option<&Path>, setting: Option<&str>) -> Self {
        let doc_dir = doc.and_then(Path::parent).map(|d| {
            if d.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                d.to_path_buf()
            }
        });
        let name = setting.unwrap_or(DEFAULT_FOLDER).trim();
        // Joining an absolute path gives that path.
        let attachments = doc_dir
            .as_ref()
            .filter(|_| !name.is_empty())
            .map(|d| d.join(name));
        Self {
            doc_dir,
            folder: folder.map(Path::to_path_buf),
            attachments,
        }
    }
}

/// An image placed for linking: its alt text and destination, as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Placed {
    pub alt: String,
    pub dest: String,
    /// What a paste of image data wrote for it, which is no one else's:
    /// removed again if the image is not inserted. None for a dropped or
    /// pasted file and its copy, which are kept.
    pub written: Option<Written>,
}

impl Placed {
    pub(crate) fn markdown(&self) -> String {
        format!("![{}]({})", self.alt, self.dest)
    }
}

/// The file a paste of image data wrote, and the folders it made for it
/// (the attachments folder, and any missing above it), deepest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Written {
    pub file: PathBuf,
    pub made: Vec<PathBuf>,
}

/// Take away each file of `written` again, then each folder made for them
/// while it is empty: one that holds anything else (another paste's image,
/// say) is kept, as is every folder that was there before. Every file
/// goes first, so a folder one paste made is not kept for the image of
/// another in the same batch. Best effort: the image is still on the
/// clipboard.
pub(crate) fn remove_written(written: &[Written]) {
    settle_written(written, written);
}

/// The folders made for pastes not settled yet (inserted or refused), with
/// how many such pastes own each. A paste that writes into one of them
/// owns it too, though another paste made it: the folder is taken away
/// only once the last of its pastes settles, refused, so two refused
/// pastes never leave it behind whichever is cleaned up first.
static UNSETTLED: std::sync::Mutex<Vec<(PathBuf, usize)>> = std::sync::Mutex::new(Vec::new());

fn unsettled() -> std::sync::MutexGuard<'static, Vec<(PathBuf, usize)>> {
    UNSETTLED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Count `w` as an owner of the folders it made, and of each unsettled
/// folder above its file that another paste made, adding those to its
/// `made` (deepest first).
fn own_folders(w: &mut Written) {
    let mut table = unsettled();
    for d in &w.made {
        match table.iter_mut().find(|(p, _)| p == d) {
            Some((_, n)) => *n += 1,
            None => table.push((d.clone(), 1)),
        }
    }
    let Some(parent) = w.file.parent() else {
        return;
    };
    for a in parent.ancestors() {
        if w.made.iter().any(|d| d == a) {
            continue;
        }
        if let Some((_, n)) = table.iter_mut().find(|(p, _)| p == a) {
            *n += 1;
            w.made.push(a.to_path_buf());
        }
    }
    w.made
        .sort_by_key(|d| std::cmp::Reverse(d.components().count()));
}

/// Settle the pastes `all`, of which `removed` were not inserted: take
/// away each file of `removed`, then each folder they own that no
/// unsettled paste still owns, while it is empty. One that holds anything
/// else (an inserted image, say) is kept, as is every folder that was
/// there before. Every file goes first, so a folder one paste made is not
/// kept for the image of another in the same batch. Best effort: the image
/// is still on the clipboard.
pub(crate) fn settle_written(all: &[Written], removed: &[Written]) {
    for w in removed {
        let _ = std::fs::remove_file(&w.file);
    }
    let mut free = vec![];
    {
        let mut table = unsettled();
        for d in all.iter().flat_map(|w| &w.made) {
            if let Some(i) = table.iter().position(|(p, _)| p == d) {
                table[i].1 -= 1;
                if table[i].1 == 0 {
                    table.swap_remove(i);
                }
            }
        }
        // Only a folder no paste still waits on: one owned by a paste
        // not settled yet stays for it.
        for d in removed.iter().flat_map(|w| &w.made) {
            if !table.iter().any(|(p, _)| p == d) && !free.contains(d) {
                free.push(d.clone());
            }
        }
    }
    free.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    remove_empty(&free);
}

/// Remove each of `dirs`, deepest first, while it is empty: `remove_dir`
/// never removes a folder with anything in it. Only a real folder: on
/// Windows `remove_dir` also takes away a symlink or junction to a folder,
/// however full, so one put in a made folder's place is left alone.
fn remove_empty(dirs: &[PathBuf]) {
    for d in dirs {
        if std::fs::symlink_metadata(d).is_ok_and(|m| is_real_dir(&m)) {
            let _ = std::fs::remove_dir(d);
        }
    }
}

/// `m` is a folder's own, not a link's: no symlink, nor (on Windows) any
/// other reparse point, such as a junction.
fn is_real_dir(m: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    m.is_dir() && !m.file_type().is_symlink()
}

/// Make folder `dir` and any missing above it, top down, adding each this
/// call made itself to `made`, deepest first, as canonical paths (`dir`
/// may be relative, or name `..`): one that `create_dir` finds already
/// there (made meanwhile by someone else) is not this call's, and is never
/// put in `made`. On an error, `made` holds what was made so far.
fn make_dirs(dir: &Path, made: &mut Vec<PathBuf>) -> std::io::Result<()> {
    let missing: Vec<&Path> = dir
        .ancestors()
        .take_while(|p| {
            !p.as_os_str().is_empty()
                && matches!(std::fs::symlink_metadata(p),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        })
        .collect();
    for d in missing.into_iter().rev() {
        match std::fs::create_dir(d) {
            Ok(()) => {
                // Made again after a retry: owned once.
                let d = std::fs::canonicalize(d)?;
                if !made.contains(&d) {
                    made.insert(0, d);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    if std::fs::metadata(dir)?.is_dir() {
        Ok(())
    } else {
        Err(std::io::Error::other("not a folder"))
    }
}

/// Make folder `dir` as `make_dirs` says, then `make(canonical dir)`,
/// which makes a new file in it; returns both. If the folder goes missing
/// on the way (a refused paste took it away, empty, a moment ago), all of
/// it is done again, once.
fn in_dir<T>(
    dir: &Path,
    made: &mut Vec<PathBuf>,
    make: impl Fn(&Path) -> std::io::Result<T>,
) -> std::io::Result<(PathBuf, T)> {
    let attempt = |made: &mut Vec<PathBuf>| -> std::io::Result<(PathBuf, T)> {
        make_dirs(dir, made)?;
        let dir = std::fs::canonicalize(dir)?;
        let t = make(&dir)?;
        Ok((dir, t))
    };
    match attempt(made) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => attempt(made),
        r => r,
    }
}

/// Place each image of `paths` by `plan`: copy it if it must be, and work
/// out its link. Reads and writes files: run it off the UI thread. An
/// error says which file and why.
pub(crate) fn place_all(paths: &[PathBuf], plan: &Plan) -> Vec<Result<Placed, String>> {
    paths.iter().map(|p| place(p, plan)).collect()
}

fn shown(p: &Path) -> String {
    p.file_name()
        .map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into())
}

fn place(src: &Path, plan: &Plan) -> Result<Placed, String> {
    let name = shown(src);
    let why = |e: std::io::Error| format!("{name}: {e}");
    if !std::fs::metadata(src).map_err(why)?.is_file() {
        return Err(format!("{name}: not a file"));
    }
    // By the name it was dropped as, not a symlink's target.
    let (alt, dropped) = (alt_text(src), src);
    let src = std::fs::canonicalize(src).map_err(why)?;
    let Some(doc_dir) = &plan.doc_dir else {
        return Ok(Placed {
            alt,
            dest: absolute_dest(&src).map_err(|e| format!("{name}: {e}"))?,
            written: None,
        });
    };
    let doc_dir = std::fs::canonicalize(doc_dir).map_err(why)?;
    let inside =
        src.starts_with(&doc_dir) || plan.folder.as_ref().is_some_and(|f| src.starts_with(f));
    let target = match &plan.attachments {
        Some(dir) if !inside => copy_into(&src, dropped, dir).map_err(why)?,
        _ => src,
    };
    let dest = link_dest(&target, &doc_dir).map_err(|e| format!("{name}: {e}"))?;
    Ok(Placed {
        alt,
        dest,
        written: None,
    })
}

/// The extension a pasted image of `format` is written with, if it is one
/// a paste writes: PNG, JPEG, GIF and WebP as they are, BMP and TIFF (a
/// Windows or macOS screenshot) as PNG. Other formats (SVG, ICO, ...) are
/// not pasted as images.
pub(crate) fn pasted_extension(format: ImageFormat) -> Option<&'static str> {
    match format {
        ImageFormat::Png | ImageFormat::Bmp | ImageFormat::Tiff => Some("png"),
        ImageFormat::Jpeg => Some("jpg"),
        ImageFormat::Gif => Some("gif"),
        ImageFormat::Webp => Some("webp"),
        _ => None,
    }
}

/// The bytes of the file written for pasted image `img`: its own, or
/// re-encoded as PNG (see `pasted_extension`), at most `cap` of them.
/// An image Live Preview would not show (wider or taller than `MAX_SIDE`,
/// or with more pixels than `MAX_ALLOC` holds) is refused from its header,
/// before any pixel is decoded, and a decode runs under the same limits.
fn pasted_bytes(img: &Image, cap: u64) -> Result<std::borrow::Cow<'_, [u8]>, String> {
    use crate::images::{MAX_ALLOC, MAX_SIDE};
    let format = match img.format {
        ImageFormat::Png => ::image::ImageFormat::Png,
        ImageFormat::Jpeg => ::image::ImageFormat::Jpeg,
        ImageFormat::Gif => ::image::ImageFormat::Gif,
        ImageFormat::Webp => ::image::ImageFormat::WebP,
        ImageFormat::Bmp => ::image::ImageFormat::Bmp,
        ImageFormat::Tiff => ::image::ImageFormat::Tiff,
        _ => return Err("not a format it can write".into()),
    };
    let too_large = || {
        format!(
            "larger than {} MiB, which is not written",
            crate::images::MAX_FILE >> 20
        )
    };
    let unreadable = |e: ::image::ImageError| format!("it can't be read ({e})");
    let reader = || ::image::ImageReader::with_format(std::io::Cursor::new(&img.bytes), format);
    let (w, h) = reader().into_dimensions().map_err(unreadable)?;
    if w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) * 4 > MAX_ALLOC {
        return Err(format!("too large to show ({w} x {h})"));
    }
    // Formats written as they are.
    if !matches!(
        format,
        ::image::ImageFormat::Bmp | ::image::ImageFormat::Tiff
    ) {
        if img.bytes.len() as u64 > cap {
            return Err(too_large());
        }
        return Ok(std::borrow::Cow::Borrowed(&img.bytes));
    }
    let mut reader = reader();
    reader.limits(crate::images::decode_limits());
    let decoded = reader.decode().map_err(unreadable)?;
    encode_png(decoded, cap).map(std::borrow::Cow::Owned)
}

/// `img` as PNG, at most `cap` bytes of it: the encoder stops once it
/// passes them. 32-bit float pixels, which PNG can't hold, become 16-bit.
fn encode_png(img: ::image::DynamicImage, cap: u64) -> Result<Vec<u8>, String> {
    use ::image::DynamicImage as D;
    let img = match img {
        D::ImageRgb32F(_) => D::ImageRgb16(img.to_rgb16()),
        D::ImageRgba32F(_) => D::ImageRgba16(img.to_rgba16()),
        other => other,
    };
    let mut out = Capped {
        bytes: Vec::new(),
        cap,
        over: false,
    };
    let encoded = img.write_with_encoder(::image::codecs::png::PngEncoder::new(&mut out));
    if out.over {
        return Err(format!(
            "larger than {} MiB as PNG, which is not written",
            cap >> 20
        ));
    }
    encoded.map_err(|e| format!("it can't be written as PNG ({e})"))?;
    Ok(out.bytes)
}

/// A writer that refuses to hold more than `cap` bytes.
struct Capped {
    bytes: Vec<u8>,
    cap: u64,
    /// A write was refused for passing `cap`.
    over: bool,
}

impl std::io::Write for Capped {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if (self.bytes.len() + buf.len()) as u64 > self.cap {
            self.over = true;
            return Err(std::io::Error::other("too large"));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Write pasted image `img` (a screenshot) to the attachments folder of
/// `plan`, or beside the Document when that setting is empty, as
/// `pasted-{stamp}.png` (`-2`, `-3`, ... when that name is taken: a file
/// already there is never overwritten, nor reused), and link it with no
/// alt text. Writes a file: run it off the UI thread. An Untitled
/// Document, with no folder to write to, is refused.
pub(crate) fn place_bytes(img: &Image, stamp: &str, plan: &Plan) -> Result<Placed, String> {
    let why = |e: String| format!("the pasted image: {e}");
    let io = |e: std::io::Error| why(e.to_string());
    let ext =
        pasted_extension(img.format).ok_or_else(|| why("not a format it can write".into()))?;
    let doc_dir = plan
        .doc_dir
        .as_ref()
        .ok_or_else(|| why("the Document is Untitled".into()))?;
    // Everything that can fail without touching the disk, first: nothing
    // is made for a paste that is refused.
    let bytes = pasted_bytes(img, crate::images::MAX_FILE).map_err(why)?;
    let doc_dir = std::fs::canonicalize(doc_dir).map_err(io)?;
    let dir = plan.attachments.as_ref().unwrap_or(&doc_dir);
    let name = |n: u32| {
        if n == 1 {
            format!("pasted-{stamp}.{ext}")
        } else {
            format!("pasted-{stamp}-{n}.{ext}")
        }
    };
    // The folders this paste makes, deepest first, taken away again (if
    // still empty) when it fails.
    let mut made = vec![];
    let written = (|| -> Result<PathBuf, String> {
        let (dir, tmp) = in_dir(dir, &mut made, |d| Temp::of_bytes(&bytes, d)).map_err(io)?;
        // The other names differ by ASCII alone: if the first can be
        // linked, so can they. (The hidden copy goes when `tmp` drops.)
        link_dest(&dir.join(name(1)), &doc_dir).map_err(why)?;
        let mut links = true;
        for n in 1..MAX_NAMES {
            let to = dir.join(name(n));
            match publish(&tmp.0, &to, &mut links) {
                Ok(()) => return Ok(to),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(io(e)),
            }
        }
        Err(why("too many files of that name".into()))
    })();
    match written {
        Ok(file) => {
            let mut w = Written { file, made };
            own_folders(&mut w);
            match link_dest(&w.file, &doc_dir) {
                Ok(dest) => Ok(Placed {
                    alt: String::new(),
                    dest,
                    written: Some(w),
                }),
                Err(e) => {
                    remove_written(std::slice::from_ref(&w));
                    Err(why(e))
                }
            }
        }
        Err(e) => {
            // Best effort, and only ever an empty folder this paste made.
            remove_empty(&made);
            Err(e)
        }
    }
}

/// Copy `src` (canonical) into folder `dir` (made if missing) under the
/// name of `dropped`, the path it was dropped as (a symlink's own name and
/// extension, not its target's), and return the copy: a file there of the
/// same name with the same bytes is reused, and one with other bytes is
/// never overwritten (`name-1.png`, ...). A file already in `dir` is its
/// own copy.
///
/// The bytes go to a hidden file in `dir` first, synced and closed, and
/// only then take the name: a crash or a failed read never leaves part of
/// an image under it, and a drop racing this one never reads one.
fn copy_into(src: &Path, dropped: &Path, dir: &Path) -> std::io::Result<PathBuf> {
    // Dropped images' folders are kept: what was made is no one's to undo.
    let (dir, tmp) = in_dir(dir, &mut vec![], |d| {
        if src.parent() == Some(d) {
            Ok(None)
        } else {
            Temp::copy_of(src, d).map(Some)
        }
    })?;
    let Some(tmp) = tmp else {
        return Ok(src.to_path_buf());
    };
    let (stem, ext) = file_parts(dropped);
    let mut links = true;
    for n in 0..MAX_NAMES {
        let name = if n == 0 {
            format!("{stem}{ext}")
        } else {
            format!("{stem}-{n}{ext}")
        };
        let to = dir.join(name);
        match publish(&tmp.0, &to, &mut links) {
            Ok(()) => return Ok(to),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if same_bytes(&tmp.0, &to) {
                    return Ok(to);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("too many files of that name"))
}

/// A copy under a hidden name, removed when dropped (if it still is there).
struct Temp(PathBuf);

impl Temp {
    /// Copy `src`, a regular file of at most `MAX_FILE` bytes, to a new
    /// hidden file in `dir`, synced and closed.
    fn copy_of(src: &Path, dir: &Path) -> std::io::Result<Self> {
        let too_large = || {
            std::io::Error::other(format!(
                "larger than {} MiB, which is not copied",
                crate::images::MAX_FILE >> 20
            ))
        };
        // Its metadata first: opening a FIFO could block.
        let m = std::fs::metadata(src)?;
        if !m.is_file() {
            return Err(std::io::Error::other("not a file"));
        }
        if m.len() > crate::images::MAX_FILE {
            return Err(too_large());
        }
        let from = std::fs::File::open(src)?;
        let (tmp, mut out) = Self::create(dir)?;
        // It may have grown since its metadata was read.
        let n = std::io::copy(&mut from.take(crate::images::MAX_FILE + 1), &mut out)?;
        if n > crate::images::MAX_FILE {
            return Err(too_large());
        }
        Self::finish(tmp, out)
    }

    /// `bytes`, at most `MAX_FILE` of them, in a new hidden file in `dir`,
    /// synced and closed.
    fn of_bytes(bytes: &[u8], dir: &Path) -> std::io::Result<Self> {
        if bytes.len() as u64 > crate::images::MAX_FILE {
            return Err(std::io::Error::other(format!(
                "larger than {} MiB, which is not written",
                crate::images::MAX_FILE >> 20
            )));
        }
        let (tmp, mut out) = Self::create(dir)?;
        out.write_all(bytes)?;
        Self::finish(tmp, out)
    }

    /// A new, empty hidden file in `dir`, open for writing.
    fn create(dir: &Path) -> std::io::Result<(Self, std::fs::File)> {
        let (path, out) = (0..MAX_NAMES)
            .find_map(|k| {
                let p = dir.join(format!(".markaround-{}-{k}.part", std::process::id()));
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&p)
                {
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                    r => Some(r.map(|f| (p, f))),
                }
            })
            .unwrap_or_else(|| Err(std::io::Error::other("no name free for a copy")))?;
        Ok((Self(path), out))
    }

    /// Sync and close `out`, the file of `tmp`: the copy is finished.
    fn finish(tmp: Self, mut out: std::fs::File) -> std::io::Result<Self> {
        out.flush()?;
        out.sync_all()?;
        // Closed before it is linked, renamed or removed (Windows).
        drop(out);
        Ok(tmp)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        // Best effort: after a rename it is gone, and a leftover hidden
        // file is no one's data.
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Give finished copy `tmp` the name `to`, never replacing what is there
/// (`AlreadyExists`). A hard link does it in one step; where the file
/// system has none (`links` is then cleared), `to` is claimed as a new
/// empty file and the copy renamed over it.
fn publish(tmp: &Path, to: &Path, links: &mut bool) -> std::io::Result<()> {
    if *links {
        match std::fs::hard_link(tmp, to) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => *links = false,
            r => return r,
        }
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)?;
    std::fs::rename(tmp, to).inspect_err(|_| {
        // The empty file claimed above; the rename's error is the one to
        // report.
        let _ = std::fs::remove_file(to);
    })
}

/// The name of `src` for its copy, as (stem, `.ext`), with characters no
/// link can name (`\`, which the canvas reads as `/`, and controls) made
/// `_`.
fn file_parts(src: &Path) -> (String, String) {
    let clean = |s: &std::ffi::OsStr| -> String {
        s.to_string_lossy()
            .chars()
            .map(|c| if c == '\\' || c.is_control() { '_' } else { c })
            .collect()
    };
    let stem = src.file_stem().map(clean).unwrap_or_default();
    let stem = if stem.is_empty() {
        "image".into()
    } else {
        stem
    };
    let ext = src
        .extension()
        .map(|e| format!(".{}", clean(e)))
        .unwrap_or_default();
    (stem, ext)
}

/// Whether `existing`, found at the name a copy of `ours` would take,
/// holds the same bytes, so the copy can be reused. Only a regular file is
/// compared: a symlink, folder, FIFO (which could block the read) or
/// device is never reused, nor is anything that can't be read.
fn same_bytes(ours: &Path, existing: &Path) -> bool {
    let regular = std::fs::symlink_metadata(existing).is_ok_and(|m| m.is_file());
    regular && compare(ours, existing).unwrap_or(false)
}

fn compare(a: &Path, b: &Path) -> std::io::Result<bool> {
    if std::fs::metadata(a)?.len() != std::fs::metadata(b)?.len() {
        return Ok(false);
    }
    let (mut fa, mut fb) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    let (mut ba, mut bb) = (vec![0u8; 64 << 10], vec![0u8; 64 << 10]);
    loop {
        let n = read_full(&mut fa, &mut ba)?;
        let m = read_full(&mut fb, &mut bb)?;
        if ba.get(..n) != bb.get(..m) {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

/// Read until `buf` is full or the file ends; how much was read.
fn read_full(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(buf.get_mut(n..).unwrap_or_default()) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// The alt text for image file `p`: its name without the extension, with
/// what Markdown would read as syntax escaped and line breaks as spaces.
pub(crate) fn alt_text(p: &Path) -> String {
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut out = String::with_capacity(stem.len());
    for c in stem.chars() {
        if c.is_control() {
            out.push(' ');
            continue;
        }
        // `&` too: `&copy;` in alt text reads as an entity.
        if matches!(c, '\\' | '[' | ']' | '*' | '`' | '<' | '&') {
            out.push('\\');
        }
        out.push(c);
    }
    out.trim().to_string()
}

/// One path component as written in a link: UTF-8, with the characters
/// listed in the module docs `%XX`-escaped. A `\\` is refused.
fn encode(part: &std::ffi::OsStr) -> Result<String, String> {
    let s = part
        .to_str()
        .ok_or_else(|| "its path is not UTF-8 text, which a link can't name".to_string())?;
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        // The canvas reads `\` as `/`, as Markdown written on Windows means.
        if c == '\\' {
            return Err("its name has a \\ in it, which a link can't name".into());
        }
        if c.is_whitespace() || c.is_control() || " %?#()<>:&".contains(c) {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    Ok(out)
}

/// The link to `target` from a Document in folder `doc_dir` (both
/// canonical): relative when they share a folder below the root, else
/// absolute.
pub(crate) fn link_dest(target: &Path, doc_dir: &Path) -> Result<String, String> {
    let t: Vec<Component> = target.components().collect();
    let d: Vec<Component> = doc_dir.components().collect();
    let common = t.iter().zip(&d).take_while(|(a, b)| a == b).count();
    let shared = t
        .iter()
        .take(common)
        .any(|c| matches!(c, Component::Normal(_)));
    if !shared {
        return absolute_dest(target);
    }
    let mut parts: Vec<String> = vec!["..".into(); d.len() - common];
    for c in t.iter().skip(common) {
        match c {
            Component::Normal(s) => parts.push(encode(s)?),
            // Canonical paths have no `.`, `..` or second root.
            _ => return absolute_dest(target),
        }
    }
    // `a:b.png` reads back as a Windows drive-relative path, which the
    // canvas refuses: `./a:b.png` does not.
    let drive_like = parts.first().is_some_and(|p| {
        p.len() > 1 && p.as_bytes()[0].is_ascii_alphabetic() && p.get(1..4) == Some("%3A")
    });
    if drive_like {
        parts.insert(0, ".".into());
    }
    Ok(parts.join("/"))
}

/// `target` (canonical) as an absolute link: `/` separators, and a
/// Windows drive as `C:`. A path on another machine can't be linked: the
/// canvas never loads one.
pub(crate) fn absolute_dest(target: &Path) -> Result<String, String> {
    let mut out = String::new();
    for c in target.components() {
        match c {
            Component::Prefix(p) => match p.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                    out.push(char::from(d));
                    out.push(':');
                }
                _ => return Err("it is on another computer, which a link can't name".into()),
            },
            Component::RootDir => out.push('/'),
            Component::Normal(s) => {
                if !out.is_empty() && !out.ends_with('/') {
                    out.push('/');
                }
                out.push_str(&encode(s)?);
            }
            Component::CurDir | Component::ParentDir => {}
        }
    }
    Ok(out)
}

/// Where images go in the Document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Spot {
    /// At this offset (a drop), the selection left alone.
    At(usize),
    /// In place of the selection (a paste), which was this when pasted.
    Selection { anchor: usize, caret: usize },
}

impl Editor {
    /// The selection as it is now, for a paste.
    pub(crate) fn selection_spot(&self) -> Spot {
        Spot::Selection {
            anchor: self.anchor,
            caret: self.caret,
        }
    }

    /// Why images can't be inserted now, if they can't.
    fn image_lock(&self) -> Option<&'static str> {
        if self.read_only.is_some() {
            Some("the Document is read-only")
        } else if self.live.mode == crate::live::ViewMode::Reading {
            Some("Reading Mode is locked for editing")
        } else {
            None
        }
    }

    /// Files dragged over the canvas: show the drop caret where images
    /// would go, if any would. GPUI sends this wherever the pointer is,
    /// even over an overlay, dialog or popover drawn above the canvas,
    /// where a drop would not reach it: only a canvas the pointer is over
    /// (its hitbox hovered) shows one.
    pub(crate) fn drag_files_over(
        &mut self,
        ev: &DragMoveEvent<ExternalPaths>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let over = self
            .layout
            .as_ref()
            .is_some_and(|l| l.hitbox.is_hovered(window));
        let wanted = over
            && ev.bounds.contains(&ev.event.position)
            && self.image_lock().is_none()
            && ev.drag(cx).paths().iter().any(|p| is_image(p));
        let hint = if wanted {
            self.drop_point(ev.event.position)
        } else {
            None
        };
        if hint != self.drop_hint {
            self.drop_hint = hint;
            cx.notify();
        }
    }

    /// Where images dropped at window point `p` go: where a caret put
    /// there settles, so the drop caret shows the cell a drop on a grid
    /// table's delimiter row or pipe goes into.
    fn drop_point(&mut self, p: Point<Pixels>) -> Option<usize> {
        let o = self.offset_at_point(p)?;
        Some(self.settled(o).unwrap_or(o))
    }

    /// Files dropped on this view's canvas: Markdown files open as tabs in
    /// its pane, and images go where the pointer is.
    pub(crate) fn drop_files(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drop_hint = None;
        let (docs, rest): (Vec<PathBuf>, Vec<PathBuf>) = paths
            .iter()
            .cloned()
            .partition(|p| markaround_search::index::is_markdown(p) && p.is_file());
        if !docs.is_empty() {
            let (handle, editor, view) = (window.window_handle(), cx.entity_id(), self.view);
            // The Workspace can't be updated from inside this Editor's update.
            cx.defer(move |cx| {
                crate::workspace::open_dropped_in_window(handle, (editor, view), docs, cx);
            });
        }
        // The layout on screen is the one the pointer was over; without
        // one (an edit since), the caret.
        let at = self
            .drop_point(window.mouse_position())
            .unwrap_or(self.caret);
        if self.insert_image_files(&rest, Spot::At(at), cx) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Insert the image files among `paths` at `spot`, copying them to the
    /// attachments folder first if they must be (see the module docs), in
    /// the resident view: the one dropped on or pasted in.
    /// The other files, Markdown included (a drop opens those before it
    /// gets here), are named in the status line. True if images are on
    /// their way.
    pub(crate) fn insert_image_files(
        &mut self,
        paths: &[PathBuf],
        spot: Spot,
        cx: &mut Context<Self>,
    ) -> bool {
        let images: Vec<PathBuf> = paths.iter().filter(|p| is_image(p)).cloned().collect();
        let others: Vec<String> = paths
            .iter()
            .filter(|p| !is_image(p))
            .map(|p| shown(p))
            .collect();
        if !others.is_empty() {
            self.status.set(crate::notice::Notice::error(format!(
                "Not inserted: {} (only PNG, JPEG, GIF, WebP and SVG images are).",
                others.join(", ")
            )));
        }
        if images.is_empty() {
            return false;
        }
        if let Some(why) = self.image_lock() {
            self.status.set(crate::notice::Notice::error(format!(
                "Images not inserted: {why}."
            )));
            return false;
        }
        let plan = self.attach_plan(cx);
        let work = cx
            .background_executor()
            .spawn(async move { place_all(&images, &plan) });
        self.insert_when_placed(work, spot, cx);
        true
    }

    /// Insert pasted image data `img` (a screenshot) in place of the
    /// selection, writing it to the attachments folder first (see
    /// `place_bytes`), as `insert_image_files` inserts files. Refused, with
    /// a status message and no file written, where images can't go or
    /// when the Document is Untitled.
    pub(crate) fn insert_image_data(&mut self, img: Image, cx: &mut Context<Self>) -> bool {
        if let Some(why) = self.image_lock() {
            self.status.set(crate::notice::Notice::error(format!(
                "Image not inserted: {why}."
            )));
            return false;
        }
        if self.path.is_none() {
            self.status.set(crate::notice::Notice::error(
                "Save the Document first to paste images.",
            ));
            return false;
        }
        let plan = self.attach_plan(cx);
        // Local time, when the paste was made.
        let stamp = jiff::ZonedDateTime::now()
            .strftime("%Y%m%d-%H%M%S")
            .to_string();
        let work = cx
            .background_executor()
            .spawn(async move { vec![place_bytes(&img, &stamp, &plan)] });
        let spot = self.selection_spot();
        self.insert_when_placed(work, spot, cx);
        true
    }

    /// Where this Document's images go, by the attachments folder setting.
    fn attach_plan(&self, cx: &App) -> Plan {
        let setting = crate::settings::get(cx, FOLDER_KEY);
        Plan::new(
            self.path.as_deref(),
            self.images.folder.as_deref(),
            setting.as_deref(),
        )
    }

    /// Insert the images `work` places, once it has, at `spot` in this
    /// view, as `finish_in_view` says.
    fn insert_when_placed(
        &mut self,
        work: Task<Vec<Result<Placed, String>>>,
        spot: Spot,
        cx: &mut Context<Self>,
    ) {
        let (revision, path, view) = (self.buffer.revision(), self.path.clone(), self.view);
        // A Markdown file dropped with them must not replace this tab
        // before they land in it.
        self.images_pending += 1;
        cx.spawn(async move |this, cx| {
            let placed = work.await;
            let written: Vec<Written> = placed
                .iter()
                .filter_map(|p| p.as_ref().ok()?.written.clone())
                .collect();
            // The Document closed meanwhile: what a paste wrote for it is
            // no one's, and so are the folders it made for it.
            let unwritten = this
                .update(cx, |e, cx| {
                    e.images_pending -= 1;
                    let unwritten = e.finish_in_view(view, placed, spot, revision, path);
                    cx.notify();
                    unwritten
                })
                .unwrap_or_else(|_| written.clone());
            // Every paste settles, inserted or not, so a folder it shares
            // with others is freed. Off the UI thread: the folder may be a
            // slow network one.
            if !written.is_empty() {
                cx.background_executor()
                    .spawn(async move { settle_written(&written, &unwritten) })
                    .await;
            }
        })
        .detach();
    }

    /// `finish_image_files` in view `view`, the one dropped on or pasted
    /// in, though another is resident now. If it closed meanwhile, at the
    /// resident view's caret: its selection is not the one pasted over.
    /// Returns what `finish_image_files` does.
    fn finish_in_view(
        &mut self,
        view: crate::views::ViewId,
        placed: Vec<Result<Placed, String>>,
        spot: Spot,
        revision: u64,
        path: Option<PathBuf>,
    ) -> Vec<Written> {
        let mut job = Some((placed, path));
        let done = self.with_view(view, |e| {
            job.take()
                .map(|(placed, path)| e.finish_image_files(placed, spot, revision, path))
        });
        if let Some((placed, path)) = job {
            let spot = match spot {
                Spot::At(_) => spot,
                Spot::Selection { .. } => Spot::At(self.caret),
            };
            return self.finish_image_files(placed, spot, revision, path);
        }
        done.flatten().unwrap_or_default()
    }

    /// Insert the images placed for a drop or paste made at `revision` of
    /// the Document, at `path`. Returns what a paste wrote for images not
    /// inserted, which is no one's, nor are the folders it made for them:
    /// for the caller to take away (`remove_written`) off the UI thread.
    pub(crate) fn finish_image_files(
        &mut self,
        placed: Vec<Result<Placed, String>>,
        spot: Spot,
        revision: u64,
        path: Option<PathBuf>,
    ) -> Vec<Written> {
        let mut images = vec![];
        let mut written = vec![];
        let mut failed = vec![];
        for p in placed {
            match p {
                Ok(p) => {
                    images.push(p.markdown());
                    written.extend(p.written);
                }
                Err(e) => failed.push(e),
            }
        }
        let refused = if self.path != path {
            Some("the Document was saved elsewhere meanwhile")
        } else {
            self.image_lock()
        };
        if let Some(why) = refused.filter(|_| !images.is_empty()) {
            self.status.set(crate::notice::Notice::error(format!(
                "Images not inserted: {why}."
            )));
            return written;
        }
        // An edit since may have moved what the drop point named, and a
        // selection made since is not the one pasted over: the caret then.
        let unchanged = self.buffer.revision() == revision;
        let spot = match spot {
            Spot::At(o) if unchanged && self.buffer.is_caret_boundary(o) => spot,
            Spot::Selection { anchor, caret }
                if unchanged && (anchor, caret) == (self.anchor, self.caret) =>
            {
                spot
            }
            _ => Spot::At(self.caret),
        };
        let inserted = images.is_empty() || self.insert_images(&images, spot);
        if !inserted {
            failed.push("images can't go there".into());
        }
        if !failed.is_empty() {
            self.status.set(crate::notice::Notice::error(format!(
                "Not inserted: {}.",
                failed.join("; ")
            )));
        }
        if inserted {
            vec![]
        } else {
            written
        }
    }

    /// Insert Markdown images `images` at `spot`, as the module docs say:
    /// on an empty line each on its own block, else inline with spaces
    /// between. One undo step; the caret ends after them.
    pub(crate) fn insert_images(&mut self, images: &[String], spot: Spot) -> bool {
        if self.locked() || images.is_empty() {
            return false;
        }
        self.end_composition();
        if let Spot::At(o) = spot {
            if !self.buffer.is_caret_boundary(o) {
                return false;
            }
            self.move_to(o, false, false);
        }
        let line = self.buffer.line_of(self.caret);
        // Not in code, Front Matter, HTML or math, whose blank lines are
        // its own text: blank lines added there would change it.
        let empty_line = self.sel().is_empty()
            && self.cell_cursor().is_none()
            && self.buffer.line_text(line).is_empty()
            && !self.literal_at(self.caret);
        if empty_line {
            let eol = self.buffer.line_ending().as_str();
            let block = images.join(&eol.repeat(2));
            let mut start = None;
            let done = self.edit_together(|e| {
                start = e.insert_block(&block, true);
                start.is_some()
            });
            if let Some(s) = start.filter(|_| done) {
                let end = s + block.len();
                if self.buffer.is_caret_boundary(end) {
                    self.move_to(end, false, false);
                }
            }
            done
        } else {
            let text = images.join(" ");
            self.edit_together(|e| e.splice(e.sel(), &text, true).is_some())
        }
    }
}

#[cfg(test)]
#[allow(clippy::string_slice)]
mod tests {
    use super::{
        absolute_dest, alt_text, is_image, link_dest, place, publish, Placed, Plan, Spot, Written,
    };
    use crate::Editor;
    use gpui_kit::{Task, TestAppContext, WindowHandle};
    use markaround_text::Buffer;
    use std::fs;
    use std::path::{Path, PathBuf};

    #[test]
    fn images_are_the_formats_the_canvas_draws() {
        for p in ["a.png", "b.JPG", "c.jpeg", "d.gif", "e.webp", "f.Svg"] {
            assert!(is_image(Path::new(p)), "{p}");
        }
        for p in ["a.bmp", "b.md", "c", "png", "d.png.txt"] {
            assert!(!is_image(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn alt_text_is_the_name_escaped() {
        assert_eq!(alt_text(Path::new("/x/My photo.png")), "My photo");
        assert_eq!(
            alt_text(Path::new("a[1]*b`c<d>e!.png")),
            "a\\[1\\]\\*b\\`c\\<d>e!"
        );
        // `\` is a path separator on Windows, so only Unix has it in a name.
        #[cfg(unix)]
        assert_eq!(alt_text(Path::new("a\\e.png")), "a\\\\e");
        assert_eq!(alt_text(Path::new("two\nlines.png")), "two lines");
        assert_eq!(alt_text(Path::new("a&copy;b.png")), "a\\&copy;b");
        assert_eq!(alt_text(Path::new("x.tar.gz")), "x.tar");
    }

    #[cfg(unix)]
    #[test]
    fn links_are_relative_when_they_share_a_folder() {
        let doc = Path::new("/home/u/notes");
        let l = |t: &str| link_dest(Path::new(t), doc).unwrap();
        assert_eq!(l("/home/u/notes/assets/a.png"), "assets/a.png");
        assert_eq!(l("/home/u/notes/a.png"), "a.png");
        assert_eq!(l("/home/u/pics/a.png"), "../pics/a.png");
        assert_eq!(l("/home/v/a.png"), "../../v/a.png");
        // Only the root in common: absolute.
        assert_eq!(l("/tmp/a.png"), "/tmp/a.png");
        assert_eq!(
            l("/home/u/notes/my pic (1)#?%:<>.png"),
            "my%20pic%20%281%29%23%3F%25%3A%3C%3E.png"
        );
        assert_eq!(l("/home/u/notes/café.png"), "café.png");
        assert_eq!(l("/home/u/notes/a&copy;b.png"), "a%26copy;b.png");
        // Not a drive-relative path once decoded.
        assert_eq!(l("/home/u/notes/a:b.png"), "./a%3Ab.png");
        assert_eq!(l("/home/u/notes/ab:c.png"), "ab%3Ac.png");
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_name_is_refused() {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::OsStr::from_bytes(b"\xff.png");
        let t = Path::new("/home/u").join(name);
        assert!(link_dest(&t, Path::new("/home/u")).is_err());
        assert!(absolute_dest(&t).is_err());
        assert!(absolute_dest(Path::new("/a\\b.png")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn windows_drives_and_shares() {
        let l = |t: &str, d: &str| link_dest(Path::new(t), Path::new(d));
        assert_eq!(l(r"\\?\C:\a\b.png", r"\\?\C:\a\doc").unwrap(), "../b.png");
        assert_eq!(l(r"\\?\D:\b.png", r"\\?\C:\a").unwrap(), "D:/b.png");
        assert_eq!(l(r"C:\x y\b.png", r"D:\a").unwrap(), "C:/x%20y/b.png");
        assert!(absolute_dest(Path::new(r"\\server\share\b.png")).is_err());
    }

    /// Every link written reads back, through the canvas's own resolver,
    /// as the file it was made for.
    #[cfg(unix)]
    #[test]
    fn links_resolve_back_to_their_file() {
        let doc = Path::new("/n/sub/doc.md");
        for t in [
            "/n/sub/a.png",
            "/n/sub/x/my pic (1).png",
            "/n/b%20c#d?.png",
            "/n/sub/a:b.png",
            "/elsewhere/ü ö.svg",
            "/n/sub/<x>y.png",
            // Entity and character references are decoded in a link
            // destination: these would name `a©b.png` and `a#b.png`.
            "/n/sub/a&copy;b.png",
            "/n/sub/a&#35;b.png",
            "/n/sub/a&amp;b&.png",
        ] {
            let dest = link_dest(Path::new(t), Path::new("/n/sub")).unwrap();
            let md = Placed {
                alt: "a".into(),
                dest: dest.clone(),
                written: None,
            }
            .markdown();
            // The destination pulldown-cmark reads back from the link.
            let parsed = pulldown_cmark::Parser::new(&md)
                .find_map(|ev| match ev {
                    pulldown_cmark::Event::Start(pulldown_cmark::Tag::Image {
                        dest_url, ..
                    }) => Some(dest_url.to_string()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{md} is no image"));
            assert_eq!(
                crate::images::resolve(&parsed, Some(doc)),
                crate::images::ImageSource::Local(PathBuf::from(t)),
                "{md}"
            );
        }
    }

    #[test]
    fn the_plan_follows_the_setting() {
        let doc = Path::new("/n/doc.md");
        let p = Plan::new(Some(doc), None, None);
        assert_eq!(p.attachments, Some(PathBuf::from("/n/assets")));
        let p = Plan::new(Some(doc), None, Some(" img/drops "));
        assert_eq!(p.attachments, Some(PathBuf::from("/n/img/drops")));
        assert_eq!(Plan::new(Some(doc), None, Some("")).attachments, None);
        #[cfg(unix)]
        assert_eq!(
            Plan::new(Some(doc), None, Some("/abs")).attachments,
            Some(PathBuf::from("/abs"))
        );
        let untitled = Plan::new(None, None, None);
        assert_eq!((untitled.doc_dir, untitled.attachments), (None, None));
    }

    fn canon(p: &Path) -> PathBuf {
        fs::canonicalize(p).unwrap()
    }

    fn pasted(format: gpui_kit::ImageFormat, bytes: Vec<u8>) -> gpui_kit::Image {
        gpui_kit::Image::from_bytes(format, bytes)
    }

    /// A 2x2 image in `format`, as the image crate writes it.
    fn encoded(format: image::ImageFormat) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([10, 20, 30, 255]),
        ))
        .write_to(&mut out, format)
        .unwrap();
        out.into_inner()
    }

    fn listing_of(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .map(|d| {
                d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[test]
    fn pasted_images_are_written_as_they_are_and_never_overwrite() {
        use super::place_bytes;
        use gpui_kit::ImageFormat;
        let notes = tempfile::tempdir().unwrap();
        let doc = notes.path().join("doc.md");
        let plan = Plan::new(Some(&doc), None, None);
        let png = crate::images::tests_png(2, 2);
        let p = place_bytes(
            &pasted(ImageFormat::Png, png.clone()),
            "20261213-101500",
            &plan,
        );
        let first = notes.path().join("assets/pasted-20261213-101500.png");
        assert_eq!(
            p.unwrap(),
            Placed {
                alt: String::new(),
                dest: "assets/pasted-20261213-101500.png".into(),
                written: Some(Written {
                    file: canon(&first),
                    made: vec![canon(&notes.path().join("assets"))],
                }),
            }
        );
        assert_eq!(fs::read(&first).unwrap(), png);
        // The same name again, even with the same bytes: `-2`, then `-3`;
        // what is there is kept.
        let other = encoded(image::ImageFormat::Png);
        for n in 2..=3 {
            let p = place_bytes(
                &pasted(ImageFormat::Png, other.clone()),
                "20261213-101500",
                &plan,
            );
            assert_eq!(
                p.unwrap().dest,
                format!("assets/pasted-20261213-101500-{n}.png")
            );
        }
        assert_eq!(fs::read(&first).unwrap(), png);
        let jpg = encoded(image::ImageFormat::Jpeg);
        let p = place_bytes(
            &pasted(ImageFormat::Jpeg, jpg.clone()),
            "20261213-101501",
            &plan,
        );
        assert_eq!(p.unwrap().dest, "assets/pasted-20261213-101501.jpg");
        assert_eq!(
            fs::read(notes.path().join("assets/pasted-20261213-101501.jpg")).unwrap(),
            jpg
        );
        // Nothing hidden is left behind.
        assert_eq!(
            listing_of(&notes.path().join("assets")),
            [
                "pasted-20261213-101500-2.png",
                "pasted-20261213-101500-3.png",
                "pasted-20261213-101500.png",
                "pasted-20261213-101501.jpg"
            ]
        );
    }

    #[test]
    fn pasted_bmp_and_tiff_become_png() {
        use super::place_bytes;
        use gpui_kit::ImageFormat;
        let notes = tempfile::tempdir().unwrap();
        let doc = notes.path().join("doc.md");
        let plan = Plan::new(Some(&doc), None, None);
        for (format, from) in [
            (ImageFormat::Bmp, image::ImageFormat::Bmp),
            (ImageFormat::Tiff, image::ImageFormat::Tiff),
        ] {
            let stamp = format!("{format:?}");
            let p = place_bytes(&pasted(format, encoded(from)), &stamp, &plan).unwrap();
            assert_eq!(p.dest, format!("assets/pasted-{stamp}.png"));
            let bytes = fs::read(notes.path().join(format!("assets/pasted-{stamp}.png"))).unwrap();
            let back = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
                .unwrap()
                .to_rgba8();
            assert_eq!(back.dimensions(), (2, 2));
            assert_eq!(back.get_pixel(1, 1).0, [10, 20, 30, 255]);
        }
        // Bytes that are no BMP: refused, nothing written.
        let bad = place_bytes(&pasted(ImageFormat::Bmp, b"nope".to_vec()), "bad", &plan);
        assert!(bad.unwrap_err().starts_with("the pasted image: "));
        assert_eq!(
            listing_of(&notes.path().join("assets")),
            ["pasted-Bmp.png", "pasted-Tiff.png"]
        );
    }

    #[test]
    fn pasted_images_too_large_to_show_are_refused_from_their_header() {
        use super::place_bytes;
        use gpui_kit::ImageFormat;
        let notes = tempfile::tempdir().unwrap();
        let doc = notes.path().join("doc.md");
        let plan = Plan::new(Some(&doc), None, None);
        // A BMP's headers claiming 20000 x 20000 pixels (1.6 GB of them),
        // and no pixels: refused before any is decoded.
        let mut bmp = b"BM".to_vec();
        for v in [54u32, 0, 54, 40, 20_000, 20_000] {
            bmp.extend_from_slice(&v.to_le_bytes());
        }
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&24u16.to_le_bytes());
        bmp.extend_from_slice(&[0; 24]);
        assert_eq!(bmp.len(), 54);
        let p = place_bytes(&pasted(ImageFormat::Bmp, bmp), "big", &plan);
        assert_eq!(
            p.unwrap_err(),
            "the pasted image: too large to show (20000 x 20000)"
        );
        // Wider than Live Preview draws, though small as a file.
        let p = place_bytes(
            &pasted(ImageFormat::Png, crate::images::tests_png(16385, 1)),
            "wide",
            &plan,
        );
        assert_eq!(
            p.unwrap_err(),
            "the pasted image: too large to show (16385 x 1)"
        );
        assert!(!notes.path().join("assets").exists());
    }

    /// A paste that fails leaves nothing behind: no file, and no folder
    /// it made.
    #[test]
    fn a_failed_paste_leaves_no_file_or_folder() {
        use super::place_bytes;
        use gpui_kit::ImageFormat;
        let notes = tempfile::tempdir().unwrap();
        let doc = notes.path().join("doc.md");
        #[cfg(unix)]
        let png = || pasted(ImageFormat::Png, crate::images::tests_png(1, 1));
        // A folder setting a link can't name (`\` on Unix): refused once
        // the folders exist, and they are taken away again.
        #[cfg(unix)]
        for setting in ["a\\b", "x/y\\z"] {
            let plan = Plan::new(Some(&doc), None, Some(setting));
            let e = place_bytes(&png(), "s", &plan).unwrap_err();
            assert!(e.contains("can't name"), "{e}");
            assert!(listing_of(notes.path()).is_empty(), "{setting}");
        }
        // Larger than MAX_FILE (a header, then padding): refused before
        // `assets/` is made.
        let mut big = crate::images::tests_png(1, 1);
        big.resize(crate::images::MAX_FILE as usize + 1, 0);
        let plan = Plan::new(Some(&doc), None, None);
        let e = place_bytes(&pasted(ImageFormat::Png, big), "s", &plan).unwrap_err();
        assert!(e.contains("larger than 64 MiB"), "{e}");
        assert!(listing_of(notes.path()).is_empty());
        // A folder that was there already is kept, even empty.
        fs::create_dir(notes.path().join("kept")).unwrap();
        #[cfg(unix)]
        {
            let plan = Plan::new(Some(&doc), None, Some("kept/a\\b"));
            assert!(place_bytes(&png(), "s", &plan).is_err());
            assert_eq!(listing_of(notes.path()), ["kept"]);
            assert!(listing_of(&notes.path().join("kept")).is_empty());
        }
    }

    #[test]
    fn float_images_become_16_bit_png_and_the_encoder_stops_at_its_cap() {
        use super::{encode_png, place_bytes};
        let float = image::DynamicImage::ImageRgba32F(image::Rgba32FImage::from_pixel(
            2,
            2,
            image::Rgba([1.0, 0.5, 0.0, 1.0]),
        ));
        let png = encode_png(float.clone(), 1 << 20).unwrap();
        let back = image::load_from_memory_with_format(&png, image::ImageFormat::Png).unwrap();
        assert!(matches!(back, image::DynamicImage::ImageRgba16(_)));
        let px = back.to_rgba16().get_pixel(1, 1).0;
        assert_eq!((px[0], px[2], px[3]), (65535, 0, 65535));
        // A float TIFF, pasted: a PNG.
        let mut tiff = std::io::Cursor::new(Vec::new());
        float.write_to(&mut tiff, image::ImageFormat::Tiff).unwrap();
        let notes = tempfile::tempdir().unwrap();
        let doc = notes.path().join("doc.md");
        let plan = Plan::new(Some(&doc), None, None);
        let tiff = pasted(gpui_kit::ImageFormat::Tiff, tiff.into_inner());
        let p = place_bytes(&tiff, "f", &plan).unwrap();
        assert_eq!(p.dest, "assets/pasted-f.png");
        // Past the cap, the encoder is stopped.
        let noise = image::RgbaImage::from_fn(64, 64, |x, y| {
            image::Rgba([(x * 7 + y * 13) as u8, (x * y) as u8, (x ^ y) as u8, 255])
        });
        let e = encode_png(image::DynamicImage::ImageRgba8(noise), 100).unwrap_err();
        assert!(e.contains("as PNG, which is not written"), "{e}");
    }

    #[test]
    fn pasted_images_follow_the_setting_and_refuse_untitled() {
        use super::{pasted_extension, place_bytes};
        use gpui_kit::ImageFormat;
        let notes = tempfile::tempdir().unwrap();
        let doc = notes.path().join("doc.md");
        let png = || pasted(ImageFormat::Png, crate::images::tests_png(1, 1));
        let p = place_bytes(&png(), "s", &Plan::new(Some(&doc), None, Some("img/x")));
        assert_eq!(p.unwrap().dest, "img/x/pasted-s.png");
        // An empty setting: beside the Document.
        let p = place_bytes(&png(), "s", &Plan::new(Some(&doc), None, Some("")));
        assert_eq!(p.unwrap().dest, "pasted-s.png");
        assert!(place_bytes(&png(), "s", &Plan::new(None, None, None)).is_err());
        for f in [ImageFormat::Svg, ImageFormat::Ico, ImageFormat::Pnm] {
            assert_eq!(pasted_extension(f), None);
            assert!(
                place_bytes(&pasted(f, vec![1]), "t", &Plan::new(Some(&doc), None, None)).is_err()
            );
        }
        assert_eq!(pasted_extension(ImageFormat::Webp), Some("webp"));
        assert_eq!(pasted_extension(ImageFormat::Gif), Some("gif"));
    }

    #[test]
    fn images_from_elsewhere_are_copied_and_never_overwrite() {
        let notes = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let doc = notes.path().join("doc.md");
        let src = outside.path().join("my pic.png");
        fs::write(&src, b"one").unwrap();
        let plan = Plan::new(Some(&doc), None, None);
        let placed = place(&src, &plan).unwrap();
        assert_eq!(placed.dest, "assets/my%20pic.png");
        assert_eq!(placed.alt, "my pic");
        let copy = notes.path().join("assets/my pic.png");
        assert_eq!(fs::read(&copy).unwrap(), b"one");
        // The same bytes again: the copy is reused.
        assert_eq!(place(&src, &plan).unwrap().dest, "assets/my%20pic.png");
        // Other bytes of the same name: a new name, the first kept.
        let other = tempfile::tempdir().unwrap();
        let src2 = other.path().join("my pic.png");
        fs::write(&src2, b"two").unwrap();
        assert_eq!(place(&src2, &plan).unwrap().dest, "assets/my%20pic-1.png");
        assert_eq!(fs::read(&copy).unwrap(), b"one");
        assert_eq!(
            fs::read(notes.path().join("assets/my pic-1.png")).unwrap(),
            b"two"
        );
        // The original is untouched.
        assert_eq!(fs::read(&src).unwrap(), b"one");
    }

    /// What already holds a copy's name is only reused when it is a
    /// regular file with the same bytes: anything else, even one that
    /// can't be read or would block a read, means trying the next name.
    #[cfg(unix)]
    #[test]
    fn a_name_held_by_something_other_than_a_file_is_skipped() {
        let notes = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let doc = notes.path().join("doc.md");
        // Empty, as a FIFO's length is: only the read could tell them apart.
        let src = outside.path().join("pic.png");
        fs::write(&src, b"").unwrap();
        let assets = notes.path().join("assets");
        fs::create_dir(&assets).unwrap();
        std::os::unix::fs::symlink(notes.path().join("gone"), assets.join("pic.png")).unwrap();
        fs::create_dir(assets.join("pic-1.png")).unwrap();
        let fifo = std::process::Command::new("mkfifo")
            .arg(assets.join("pic-2.png"))
            .status()
            .unwrap();
        assert!(fifo.success());
        // A symlink to a file with the same bytes is not reused either.
        fs::write(notes.path().join("same.png"), b"").unwrap();
        std::os::unix::fs::symlink(notes.path().join("same.png"), assets.join("pic-3.png"))
            .unwrap();
        let plan = Plan::new(Some(&doc), None, None);
        assert_eq!(place(&src, &plan).unwrap().dest, "assets/pic-4.png");
        assert!(assets.join("pic-4.png").is_file());
    }

    /// The files in `dir`, sorted, hidden ones included.
    fn listing(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// A copy leaves no hidden file behind, refuses an image larger than
    /// the canvas reads, and an image already in the attachments folder is
    /// its own copy.
    #[test]
    fn copies_are_capped_and_leave_nothing_behind() {
        let notes = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let doc = notes.path().join("doc.md");
        let assets = notes.path().join("assets");
        let plan = Plan::new(Some(&doc), None, None);
        let src = outside.path().join("a.png");
        fs::write(&src, b"a").unwrap();
        assert_eq!(place(&src, &plan).unwrap().dest, "assets/a.png");
        assert_eq!(listing(&assets), ["a.png"]);

        let big = outside.path().join("big.png");
        fs::File::create(&big)
            .unwrap()
            .set_len(crate::images::MAX_FILE + 1)
            .unwrap();
        let e = place(&big, &plan).unwrap_err();
        assert!(e.starts_with("big.png: larger than 64 MiB"), "{e}");
        assert_eq!(listing(&assets), ["a.png"]);

        // The attachments folder outside the Document's: an image in it
        // is linked where it is, not copied beside itself.
        let shared = tempfile::tempdir().unwrap();
        let pic = shared.path().join("b.png");
        fs::write(&pic, b"b").unwrap();
        let setting = canon(shared.path()).to_string_lossy().into_owned();
        let plan = Plan::new(Some(&doc), None, Some(&setting));
        assert_eq!(
            place(&pic, &plan).unwrap().dest,
            link_dest(&canon(&pic), &canon(notes.path())).unwrap()
        );
        assert_eq!(listing(shared.path()), ["b.png"]);
    }

    /// Without hard links, a copy still never replaces a file.
    #[test]
    fn publishing_without_hard_links_never_overwrites() {
        let d = tempfile::tempdir().unwrap();
        let (tmp, to) = (d.path().join(".t"), d.path().join("a.png"));
        fs::write(&tmp, b"new").unwrap();
        fs::write(&to, b"old").unwrap();
        let mut links = false;
        let e = publish(&tmp, &to, &mut links).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&to).unwrap(), b"old");
        let free = d.path().join("a-1.png");
        publish(&tmp, &free, &mut links).unwrap();
        assert_eq!(fs::read(&free).unwrap(), b"new");
        assert!(!tmp.exists());
        // With them, the copy keeps both names until its guard goes.
        fs::write(&tmp, b"x").unwrap();
        let mut links = true;
        publish(&tmp, &d.path().join("b.png"), &mut links).unwrap();
        assert!(links);
        assert_eq!(fs::read(d.path().join("b.png")).unwrap(), b"x");
    }

    /// A symlink is copied under its own name, not its target's.
    #[cfg(unix)]
    #[test]
    fn a_symlink_is_copied_under_its_own_name() {
        let notes = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let doc = notes.path().join("doc.md");
        let target = outside.path().join("blob.dat");
        fs::write(&target, b"png").unwrap();
        let link = outside.path().join("pic.png");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let placed = place(&link, &Plan::new(Some(&doc), None, None)).unwrap();
        assert_eq!(
            (placed.alt.as_str(), placed.dest.as_str()),
            ("pic", "assets/pic.png")
        );
        assert_eq!(
            fs::read(notes.path().join("assets/pic.png")).unwrap(),
            b"png"
        );
    }

    #[test]
    fn images_inside_the_documents_folder_or_the_folder_stay_put() {
        let root = tempfile::tempdir().unwrap();
        let sub = root.path().join("docs");
        let pics = root.path().join("pics");
        fs::create_dir_all(sub.join("img")).unwrap();
        fs::create_dir_all(&pics).unwrap();
        fs::write(sub.join("img/a.png"), b"a").unwrap();
        fs::write(pics.join("b.png"), b"b").unwrap();
        let doc = sub.join("doc.md");
        let folder = canon(root.path());
        let plan = Plan::new(Some(&doc), Some(&folder), None);
        assert_eq!(
            place(&sub.join("img/a.png"), &plan).unwrap().dest,
            "img/a.png"
        );
        assert_eq!(
            place(&pics.join("b.png"), &plan).unwrap().dest,
            "../pics/b.png"
        );
        assert!(!sub.join("assets").exists(), "nothing was copied");
        // Without the Folder, the one outside the Document's folder is copied.
        let plan = Plan::new(Some(&doc), None, None);
        assert_eq!(
            place(&pics.join("b.png"), &plan).unwrap().dest,
            "assets/b.png"
        );
        // An empty setting links it in place.
        let plan = Plan::new(Some(&doc), None, Some(""));
        assert_eq!(
            place(&pics.join("b.png"), &plan).unwrap().dest,
            "../pics/b.png"
        );
    }

    #[test]
    fn an_untitled_document_links_in_place_by_absolute_path() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("a b.png");
        fs::write(&src, b"a").unwrap();
        let placed = place(&src, &Plan::new(None, None, None)).unwrap();
        assert_eq!(placed.dest, absolute_dest(&canon(&src)).unwrap());
        assert!(placed.dest.ends_with("/a%20b.png"), "{}", placed.dest);
    }

    #[test]
    fn missing_files_and_folders_are_refused_by_name() {
        let d = tempfile::tempdir().unwrap();
        let plan = Plan::new(Some(&d.path().join("doc.md")), None, None);
        let e = place(&d.path().join("gone.png"), &plan).unwrap_err();
        assert!(e.starts_with("gone.png: "), "{e}");
        fs::create_dir(d.path().join("dir.png")).unwrap();
        assert_eq!(
            place(&d.path().join("dir.png"), &plan).unwrap_err(),
            "dir.png: not a file"
        );
    }

    fn editor(cx: &mut TestAppContext, text: &str) -> WindowHandle<Editor> {
        let text = text.to_string();
        cx.add_window(move |_, cx| {
            let mut e = Editor::open(None, cx.focus_handle());
            e.buffer = Buffer::open(text.as_bytes()).unwrap();
            e.live.reset();
            e
        })
    }

    const A: &str = "![a](a.png)";
    const B: &str = "![b](b.png)";

    #[gpui_kit::test]
    fn on_an_empty_line_each_image_is_its_own_block(cx: &mut TestAppContext) {
        let doc = "one\r\n\r\n\r\ntwo\r\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            let at = doc.find("\r\n\r\n\r\n").unwrap() + 4;
            assert!(e.insert_images(&[A.into(), B.into()], Spot::At(at)));
            assert_eq!(
                e.buffer.text(),
                format!("one\r\n\r\n{A}\r\n\r\n{B}\r\n\r\ntwo\r\n")
            );
            assert_eq!(e.caret, e.buffer.text().find(B).unwrap() + B.len());
            // One undo step, back to the bytes as they were.
            e.undo();
            assert_eq!(e.buffer.text(), doc);
        })
        .unwrap();
    }

    /// An empty line of a code block or Front Matter is its text: images
    /// go there as they are, with no blank lines added around them.
    #[gpui_kit::test]
    fn in_literal_blocks_an_empty_line_gets_no_blank_lines(cx: &mut TestAppContext) {
        for (doc, at) in [
            ("```\na\n\nb\n```\n", 6),
            ("- item\n\n  ```\n  a\n\n  b\n  ```\n", 18),
            ("---\nt: 1\n\nu: 2\n---\n\nx\n", 9),
        ] {
            let w = editor(cx, doc);
            w.update(cx, |e, _, _| {
                assert_eq!(e.buffer.line_text(e.buffer.line_of(at)), "", "{doc:?}");
                assert!(e.insert_images(&[A.into()], Spot::At(at)));
                let mut want = doc.to_string();
                want.insert_str(at, A);
                assert_eq!(e.buffer.text(), want);
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn in_text_images_go_inline_at_the_drop_point(cx: &mut TestAppContext) {
        let doc = "hello world\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            // A selection elsewhere is not replaced by a drop.
            e.select_range(0..5);
            assert!(e.insert_images(&[A.into(), B.into()], Spot::At(6)));
            assert_eq!(e.buffer.text(), format!("hello {A} {B}world\n"));
            assert_eq!(
                (e.anchor, e.caret),
                (6 + A.len() + 1 + B.len(), 6 + A.len() + 1 + B.len())
            );
            e.undo();
            assert_eq!(e.buffer.text(), doc);
            // A paste replaces the selection.
            e.select_range(0..5);
            assert!(e.insert_images(&[A.into()], e.selection_spot()));
            assert_eq!(e.buffer.text(), format!("{A} world\n"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn locked_documents_and_bad_offsets_refuse(cx: &mut TestAppContext) {
        let doc = "héllo\n";
        let w = editor(cx, doc);
        w.update(cx, |e, _, _| {
            assert!(!e.insert_images(&[A.into()], Spot::At(2)), "inside a char");
            assert!(!e.insert_images(&[A.into()], Spot::At(99)));
            e.set_view_mode(crate::live::ViewMode::Reading);
            assert!(!e.insert_images(&[A.into()], Spot::At(0)));
            e.finish_image_files(
                vec![Ok(Placed {
                    alt: "a".into(),
                    dest: "a.png".into(),
                    written: None,
                })],
                Spot::At(0),
                e.buffer.revision(),
                None,
            );
            assert!(e.status.text().unwrap().contains("Reading Mode"));
            e.set_view_mode(crate::live::ViewMode::Live);
            e.read_only = Some("x".into());
            assert!(!e.insert_images(&[A.into()], Spot::At(0)));
            assert_eq!(e.buffer.text(), doc);
            assert!(!e.buffer.is_dirty());
        })
        .unwrap();
    }

    /// A pasted image's file, when the image is not inserted, is taken
    /// away again; a dropped file never is.
    #[gpui_kit::test]
    fn a_refused_paste_removes_the_file_it_wrote(cx: &mut TestAppContext) {
        // The status bar's Notice has a gpui-kit button.
        crate::ribbon::init_for_tests(cx);
        let d = tempfile::tempdir().unwrap();
        let (pasted, dropped) = (d.path().join("pasted.png"), d.path().join("dropped.png"));
        fs::write(&pasted, b"p").unwrap();
        fs::write(&dropped, b"d").unwrap();
        let placed = || {
            vec![
                Ok(Placed {
                    alt: String::new(),
                    dest: "pasted.png".into(),
                    written: Some(Written {
                        file: pasted.clone(),
                        made: vec![],
                    }),
                }),
                Ok(Placed {
                    alt: "d".into(),
                    dest: "dropped.png".into(),
                    written: None,
                }),
            ]
        };
        let w = editor(cx, "x\n");
        // Saved elsewhere meanwhile: refused, and taken away (off the UI
        // thread) once the background has run.
        w.update(cx, |e, _, cx| {
            e.insert_when_placed(Task::ready(placed()), Spot::At(0), cx);
            e.path = Some(d.path().join("other.md"));
        })
        .unwrap();
        cx.run_until_parked();
        w.update(cx, |e, _, cx| {
            assert!(e.status.text().unwrap().contains("saved elsewhere"));
            assert!(!pasted.exists());
            assert!(dropped.exists());
            // Inserted: kept.
            fs::write(&pasted, b"p").unwrap();
            e.path = None;
            e.insert_when_placed(Task::ready(placed()), Spot::At(0), cx);
        })
        .unwrap();
        cx.run_until_parked();
        w.update(cx, |e, _, _| {
            assert_eq!(e.buffer.text(), "![](pasted.png) ![d](dropped.png)x\n");
            assert!(pasted.exists());
        })
        .unwrap();
    }

    /// Found by the Greptile review: a pasted image refused once written
    /// (Reading Mode came on before it landed) took its file away but
    /// left the `assets/` folder the paste made for it.
    #[gpui_kit::test]
    fn a_refused_paste_removes_the_folders_it_made(cx: &mut TestAppContext) {
        // The status bar's Notice has a gpui-kit button.
        crate::ribbon::init_for_tests(cx);
        use super::place_bytes;
        use gpui_kit::ImageFormat;
        let d = tempfile::tempdir().unwrap();
        let doc = d.path().join("doc.md");
        let png = || pasted(ImageFormat::Png, crate::images::tests_png(1, 1));
        let w = editor(cx, "x\n");
        let refuse = |cx: &mut TestAppContext, placed: Vec<Result<Placed, String>>| {
            w.update(cx, |e, _, cx| {
                e.path = Some(doc.clone());
                e.live.mode = crate::live::ViewMode::Reading;
                e.insert_when_placed(Task::ready(placed), Spot::At(0), cx);
            })
            .unwrap();
            cx.run_until_parked();
            w.update(cx, |e, _, _| {
                assert!(e.status.text().unwrap().contains("Reading Mode"));
                assert_eq!(e.buffer.text(), "x\n");
            })
            .unwrap();
        };
        // The default folder, and a nested one: every folder made goes.
        for setting in [None, Some("pics/2026/dec")] {
            let plan = Plan::new(Some(&doc), None, setting);
            let placed = place_bytes(&png(), "s", &plan).unwrap();
            assert!(!listing_of(d.path()).is_empty());
            refuse(cx, vec![Ok(placed)]);
            assert!(listing_of(d.path()).is_empty(), "{setting:?}");
        }
        // A folder made for this paste that now holds something else (a
        // second paste's image), and one that was there before: kept.
        let plan = Plan::new(Some(&doc), None, Some("new/deep"));
        let first = place_bytes(&png(), "s", &plan).unwrap();
        let second = place_bytes(&png(), "t", &plan).unwrap();
        // The second shares the folders the first made, unsettled still.
        assert_eq!(
            second.written.as_ref().unwrap().made,
            first.written.as_ref().unwrap().made
        );
        refuse(cx, vec![Ok(first)]);
        assert_eq!(listing_of(&d.path().join("new/deep")), ["pasted-t.png"]);
        fs::create_dir(d.path().join("kept")).unwrap();
        let plan = Plan::new(Some(&doc), None, Some("kept"));
        let third = place_bytes(&png(), "u", &plan).unwrap();
        refuse(cx, vec![Ok(third)]);
        assert!(d.path().join("kept").is_dir());
        assert!(listing_of(&d.path().join("kept")).is_empty());
    }

    /// Found by the Neon review: the folders a paste owns are the ones
    /// `create_dir` itself made, deepest first, never one found there; and
    /// what stands in a made folder's place later (a link to a folder, on
    /// Windows taken away by `remove_dir` however full its target) is kept.
    #[test]
    fn only_folders_made_here_are_owned_and_links_are_never_removed() {
        use super::{make_dirs, remove_empty};
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("a")).unwrap();
        let mut made = vec![];
        make_dirs(&d.path().join("a/b/c"), &mut made).unwrap();
        assert_eq!(
            made,
            [canon(&d.path().join("a/b/c")), canon(&d.path().join("a/b"))]
        );
        let mut again = vec![];
        make_dirs(&d.path().join("a/b/c"), &mut again).unwrap();
        assert!(again.is_empty());
        fs::write(d.path().join("f"), b"").unwrap();
        assert!(make_dirs(&d.path().join("f"), &mut again).is_err());
        assert!(make_dirs(&d.path().join("f/g"), &mut again).is_err());
        assert!(again.is_empty());
        // A folder made for a paste, replaced since by a link to a full one.
        let full = d.path().join("full");
        fs::create_dir(&full).unwrap();
        fs::write(full.join("keep.png"), b"k").unwrap();
        let link = d.path().join("link");
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&full, &link);
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&full, &link);
        // Windows makes symlinks only with Developer Mode on.
        if linked.is_ok() {
            remove_empty(std::slice::from_ref(&link));
            assert!(fs::symlink_metadata(&link).is_ok());
            assert_eq!(listing_of(&full), ["keep.png"]);
        }
        remove_empty(&made);
        assert_eq!(listing_of(&d.path().join("a")), Vec::<String>::new());
    }

    /// Found by the Neon review: a batch removed item by item kept the
    /// folder the first paste made while the second's image was still in
    /// it, and the second, which made none, left it behind.
    #[test]
    fn a_refused_batch_removes_its_files_then_its_folders() {
        use super::{place_bytes, remove_written};
        use gpui_kit::ImageFormat;
        let d = tempfile::tempdir().unwrap();
        let plan = Plan::new(Some(&d.path().join("doc.md")), None, Some("new/deep"));
        let png = || pasted(ImageFormat::Png, crate::images::tests_png(1, 1));
        let first = place_bytes(&png(), "s", &plan).unwrap().written.unwrap();
        let second = place_bytes(&png(), "t", &plan).unwrap().written.unwrap();
        // The second made no folder, but shares the first's.
        assert_eq!(second.made, first.made);
        remove_written(&[first, second]);
        assert!(listing_of(d.path()).is_empty());
    }

    /// Found by Greptile: two refused pastes cleaned up one at a time left
    /// the folder the first made. Its cleanup kept it for the second's
    /// image, and the second, which made none, never took it away.
    #[test]
    fn refused_pastes_cleaned_up_one_at_a_time_leave_no_folder() {
        use super::{place_bytes, remove_written, settle_written};
        use gpui_kit::ImageFormat;
        let d = tempfile::tempdir().unwrap();
        let plan = Plan::new(Some(&d.path().join("doc.md")), None, Some("new/deep"));
        let png = || pasted(ImageFormat::Png, crate::images::tests_png(1, 1));
        let first = place_bytes(&png(), "s", &plan).unwrap().written.unwrap();
        let second = place_bytes(&png(), "t", &plan).unwrap().written.unwrap();
        remove_written(std::slice::from_ref(&first));
        assert_eq!(listing_of(&d.path().join("new/deep")).len(), 1);
        remove_written(std::slice::from_ref(&second));
        assert!(listing_of(d.path()).is_empty());
        // Either order, and an inserted paste keeps the folder with its
        // image, though the refused one settles last.
        let first = place_bytes(&png(), "u", &plan).unwrap().written.unwrap();
        let second = place_bytes(&png(), "v", &plan).unwrap().written.unwrap();
        settle_written(std::slice::from_ref(&second), &[]);
        remove_written(std::slice::from_ref(&first));
        assert_eq!(
            listing_of(&d.path().join("new/deep")),
            [second.file.file_name().unwrap().to_string_lossy()]
        );
        // A paste into a folder that is no unsettled paste's owns nothing.
        let third = place_bytes(&png(), "w", &plan).unwrap().written.unwrap();
        assert!(third.made.is_empty());
        remove_written(std::slice::from_ref(&third));
        assert_eq!(listing_of(&d.path().join("new/deep")).len(), 1);
    }

    /// Found by Greptile: the folder could go between being made and the
    /// file being written into it, before the retry covered that step.
    /// The whole of it, folder and all, is done again.
    #[test]
    fn a_folder_gone_before_the_write_is_made_again_with_it() {
        use super::in_dir;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("a/assets");
        let mut made = vec![];
        let calls = std::cell::Cell::new(0);
        let (at, ()) = in_dir(&dir, &mut made, |at| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                fs::remove_dir(at).unwrap();
                fs::remove_dir(at.parent().unwrap()).unwrap();
                return Err(std::io::ErrorKind::NotFound.into());
            }
            fs::write(at.join("x"), b"x")
        })
        .unwrap();
        assert_eq!(calls.get(), 2);
        assert_eq!(at, canon(&dir));
        assert_eq!(listing_of(&dir), ["x"]);
        assert!(made.contains(&canon(&dir)));
    }

    /// Found by the Neon review: a refused paste's cleanup can take away
    /// a shared folder, empty for a moment, just as another paste or drop
    /// writes into it. The folder is made again, once, and owned anew.
    #[test]
    fn a_folder_taken_away_meanwhile_is_made_again() {
        use super::in_dir;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("assets");
        let mut made = vec![];
        in_dir(&dir, &mut made, |d| fs::write(d.join("x"), b"x")).unwrap();
        assert_eq!(made, [canon(&dir)]);
        assert_eq!(listing_of(&dir), ["x"]);
        // Another error is not retried.
        let calls = std::cell::Cell::new(0);
        let e = in_dir(&dir, &mut made, |_| -> std::io::Result<()> {
            calls.set(calls.get() + 1);
            Err(std::io::Error::other("no"))
        });
        assert!(e.is_err());
        assert_eq!(calls.get(), 1);
    }

    /// Found by the Neon review: the folders a paste made were kept as
    /// the attachments folder was named, so a Document path or setting
    /// with `..` in it gave `new/..` (the Document's own folder) as one,
    /// and a relative one gave paths that change with the working folder.
    #[test]
    fn the_folders_a_paste_made_are_canonical() {
        use super::place_bytes;
        use gpui_kit::ImageFormat;
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join("sub")).unwrap();
        let doc = d.path().join("sub/../doc.md");
        let plan = Plan::new(Some(&doc), None, Some("new/../assets"));
        let png = pasted(ImageFormat::Png, crate::images::tests_png(1, 1));
        let w = place_bytes(&png, "s", &plan).unwrap().written.unwrap();
        let assets = canon(&d.path().join("assets"));
        // Unix makes `new` on the way to `new/..`; Windows folds `new/..`
        // away before it reaches the disk, so makes `assets` alone.
        let mut expected = vec![assets];
        if cfg!(not(windows)) {
            expected.push(canon(&d.path().join("new")));
        }
        assert_eq!(w.made, expected);
        assert!(!w.made.contains(&canon(d.path())));
        super::remove_written(&[w]);
        assert_eq!(listing_of(d.path()), ["sub"]);
    }

    #[gpui_kit::test]
    fn an_edit_before_the_copy_ends_moves_the_images_to_the_caret(cx: &mut TestAppContext) {
        let w = editor(cx, "abc\n");
        w.update(cx, |e, _, _| {
            let rev = e.buffer.revision();
            e.move_to(3, false, false);
            e.insert("d", true);
            let placed = vec![
                Ok(Placed {
                    alt: "a".into(),
                    dest: "a.png".into(),
                    written: None,
                }),
                Err("gone.png: not found".into()),
            ];
            e.finish_image_files(placed, Spot::At(0), rev, None);
            assert_eq!(e.buffer.text(), format!("abcd{A}\n"));
            assert_eq!(e.status.text(), Some("Not inserted: gone.png: not found."));
        })
        .unwrap();
    }

    /// A paste replaces the selection it was made over; if the selection
    /// changed before the copy ended, the images go at the caret instead.
    #[gpui_kit::test]
    fn a_selection_changed_before_the_copy_ends_is_not_replaced(cx: &mut TestAppContext) {
        let a = || {
            vec![Ok(Placed {
                alt: "a".into(),
                dest: "a.png".into(),
                written: None,
            })]
        };
        let w = editor(cx, "say hi\n");
        w.update(cx, |e, _, _| {
            let rev = e.buffer.revision();
            e.select_range(4..6);
            let spot = e.selection_spot();
            e.finish_image_files(a(), spot, rev, None);
            assert_eq!(e.buffer.text(), format!("say {A}\n"));
            e.undo();
            e.select_range(4..6);
            let (rev, spot) = (e.buffer.revision(), e.selection_spot());
            e.select_range(0..3);
            e.finish_image_files(a(), spot, rev, None);
            assert_eq!(e.buffer.text(), format!("say{A} hi\n"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn dropped_files_are_copied_then_inserted(cx: &mut TestAppContext) {
        let notes = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let doc = notes.path().join("doc.md");
        fs::write(&doc, "text\n").unwrap();
        let src = outside.path().join("shot.png");
        fs::write(&src, crate::images::tests_png(2, 2)).unwrap();
        let pdf = outside.path().join("paper.pdf");
        fs::write(&pdf, b"%PDF").unwrap();
        // The status bar's Notice has a gpui-kit button.
        crate::ribbon::init_for_tests(cx);
        let w = cx.add_window(|_, cx| Editor::open(Some(doc.clone()), cx.focus_handle()));
        w.update(cx, |e, _, cx| {
            assert!(e.insert_image_files(&[src.clone(), pdf.clone()], Spot::At(5), cx));
        })
        .unwrap();
        cx.run_until_parked();
        w.update(cx, |e, _, _| {
            assert_eq!(e.buffer.text(), "text\n\n![shot](assets/shot.png)\n");
            assert!(e.status.text().unwrap().contains("paper.pdf"));
        })
        .unwrap();
        assert!(notes.path().join("assets/shot.png").is_file());
    }
    /// The window point mid-way down `line` of the active Document, `dx`
    /// into its text.
    fn point_at(
        cx: &mut TestAppContext,
        w: WindowHandle<crate::workspace::Workspace>,
        line: usize,
        dx: f32,
    ) -> gpui_kit::Point<gpui_kit::Pixels> {
        w.update(cx, |ws, _, cx| {
            let e = ws.active_editor().unwrap().read(cx);
            let l = e.layout.as_ref().expect("painted");
            let b = l.bounds;
            gpui_kit::point(
                l.text_left + gpui_kit::px(dx),
                b.top() + gpui_kit::px(crate::PAD + crate::LINE_H * (line as f32 + 0.5)),
            )
        })
        .unwrap()
    }

    fn active_text(
        cx: &mut TestAppContext,
        w: WindowHandle<crate::workspace::Workspace>,
    ) -> (String, Option<usize>, String) {
        w.update(cx, |ws, _, cx| {
            let e = ws.active_editor().unwrap().read(cx);
            (e.buffer.text(), e.drop_hint, e.file_name())
        })
        .unwrap()
    }

    /// Files dragged from the OS, as GPUI delivers them: a drop caret
    /// while over the canvas, then images at the drop point and Markdown
    /// files opened.
    #[gpui_kit::test]
    fn os_file_drops_insert_images_and_open_markdown(cx: &mut TestAppContext) {
        use gpui_kit::{ExternalPaths, FileDropEvent, VisualTestContext};
        let d = tempfile::tempdir().unwrap();
        let doc = d.path().join("doc.md");
        fs::write(&doc, "hello\n\nworld\n").unwrap();
        let other = d.path().join("other.md");
        fs::write(&other, "# other\n").unwrap();
        let img = d.path().join("pic.png");
        fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
        crate::ribbon::init_for_tests(cx);
        let w = cx.add_window({
            let doc = doc.clone();
            move |window, cx| crate::workspace::Workspace::new(None, vec![doc], window, cx)
        });
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
        let paths = |p: &[&PathBuf]| ExternalPaths(p.iter().map(|p| (*p).clone()).collect());

        // A drag over the empty line shows where the images would go.
        let at = point_at(cx, w, 1, 4.0);
        vcx.simulate_event(FileDropEvent::Entered {
            position: at,
            paths: paths(&[&img, &other]),
        });
        vcx.simulate_event(FileDropEvent::Pending { position: at });
        assert_eq!(active_text(cx, w).1, Some(6));
        // It leaves the window: the drop caret goes.
        vcx.simulate_event(FileDropEvent::Exited);
        vcx.run_until_parked();
        assert_eq!(active_text(cx, w).1, None);

        // Dropped there: the image as its own block, the Markdown file
        // opened in a tab.
        vcx.simulate_event(FileDropEvent::Entered {
            position: at,
            paths: paths(&[&img, &other]),
        });
        vcx.simulate_event(FileDropEvent::Submit { position: at });
        vcx.run_until_parked();
        let doc_text = w
            .update(cx, |ws, _, cx| {
                let names: Vec<_> = ws.editors().map(|e| e.read(cx).file_name()).collect();
                assert_eq!(names, ["doc.md", "other.md"]);
                ws.editors().next().unwrap().read(cx).buffer.text()
            })
            .unwrap();
        assert_eq!(doc_text, "hello\n\n![pic](pic.png)\n\nworld\n");
        // Opened, so not named as not inserted.
        let status = w
            .update(cx, |ws, _, cx| {
                ws.editors()
                    .next()
                    .unwrap()
                    .read(cx)
                    .status
                    .text()
                    .map(str::to_owned)
            })
            .unwrap();
        assert!(status.is_none(), "{status:?}");
        assert!(
            !d.path().join("assets").exists(),
            "beside the Document: linked in place"
        );
        assert_eq!(active_text(cx, w).2, "other.md");
    }

    /// Images and a Markdown file dropped together on an Untitled tab
    /// nobody typed in: the Markdown file opens in a new tab, as the
    /// images are still on their way to this one.
    #[gpui_kit::test]
    fn a_mixed_drop_keeps_a_pristine_tab_for_its_images(cx: &mut TestAppContext) {
        use gpui_kit::{ExternalPaths, FileDropEvent, VisualTestContext};
        let d = tempfile::tempdir().unwrap();
        let other = d.path().join("other.md");
        fs::write(&other, "# other\n").unwrap();
        let img = d.path().join("pic.png");
        fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
        crate::ribbon::init_for_tests(cx);
        let w =
            cx.add_window(|window, cx| crate::workspace::Workspace::new(None, vec![], window, cx));
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
        assert!(w.update(cx, |ws, _, cx| ws.is_pristine(cx)).unwrap());
        let at = point_at(cx, w, 0, 4.0);
        vcx.simulate_event(FileDropEvent::Entered {
            position: at,
            paths: ExternalPaths([img.clone(), other.clone()].into_iter().collect()),
        });
        vcx.simulate_event(FileDropEvent::Submit { position: at });
        vcx.run_until_parked();
        let texts = w
            .update(cx, |ws, _, cx| {
                ws.editors()
                    .map(|e| (e.read(cx).file_name(), e.read(cx).buffer.text()))
                    .collect::<Vec<_>>()
            })
            .unwrap();
        assert_eq!(texts.len(), 2, "{texts:?}");
        assert!(texts[0].1.starts_with("![pic]("), "{texts:?}");
        assert_eq!(texts[1].0, "other.md");
    }

    /// Over a grid table's delimiter row, the drop caret shows the cell
    /// the images go into: the header's first, as for a click there.
    #[gpui_kit::test]
    fn a_drop_on_a_delimiter_row_goes_where_its_caret_shows(cx: &mut TestAppContext) {
        use gpui_kit::{ExternalPaths, FileDropEvent, VisualTestContext};
        let d = tempfile::tempdir().unwrap();
        let doc = d.path().join("doc.md");
        fs::write(&doc, "text\n\n| a | b |\n|---|---|\n| c | d |\n").unwrap();
        let img = d.path().join("pic.png");
        fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
        crate::ribbon::init_for_tests(cx);
        let w = cx.add_window({
            let doc = doc.clone();
            move |window, cx| crate::workspace::Workspace::new(None, vec![doc], window, cx)
        });
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
        // Mid-way down the delimiter row (line 3), over its second column.
        let at = w
            .update(cx, |ws, _, cx| {
                ws.active_editor().unwrap().update(cx, |e, _| {
                    let (b, left) = {
                        let l = e.layout.as_ref().expect("painted");
                        (l.bounds, l.text_left)
                    };
                    let g = e.geometry_rc();
                    gpui_kit::point(
                        left + gpui_kit::px(60.),
                        b.top() + gpui_kit::px(crate::PAD + g.y_of(3) + g.height(3) / 2.),
                    )
                })
            })
            .unwrap();
        vcx.simulate_event(FileDropEvent::Entered {
            position: at,
            paths: ExternalPaths([img.clone()].into_iter().collect()),
        });
        vcx.simulate_event(FileDropEvent::Pending { position: at });
        let header_a = "text\n\n| a".len();
        assert_eq!(active_text(cx, w).1, Some(header_a));
        vcx.simulate_event(FileDropEvent::Submit { position: at });
        vcx.run_until_parked();
        let text = active_text(cx, w).0;
        assert!(
            text.starts_with("text\n\n| a![pic](pic.png) | b |\n"),
            "{text:?}"
        );
    }

    /// No drop caret under an overlay over the canvas, where a drop would
    /// not reach it.
    #[gpui_kit::test]
    fn no_drop_caret_under_an_overlay(cx: &mut TestAppContext) {
        use gpui_kit::{ExternalPaths, FileDropEvent, VisualTestContext};
        let d = tempfile::tempdir().unwrap();
        let doc = d.path().join("doc.md");
        fs::write(&doc, "hello\n\nworld\n").unwrap();
        let img = d.path().join("pic.png");
        fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
        crate::ribbon::init_for_tests(cx);
        let w = cx.add_window({
            let doc = doc.clone();
            move |window, cx| crate::workspace::Workspace::new(None, vec![doc], window, cx)
        });
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
        let at = point_at(cx, w, 1, 4.0);
        let drag = |vcx: &mut VisualTestContext| {
            vcx.simulate_event(FileDropEvent::Entered {
                position: at,
                paths: ExternalPaths([img.clone()].into_iter().collect()),
            });
            vcx.simulate_event(FileDropEvent::Pending { position: at });
        };
        drag(&mut vcx);
        assert_eq!(active_text(cx, w).1, Some(6), "uncovered: a drop caret");
        vcx.simulate_event(FileDropEvent::Exited);
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.activate_window();
            window.dispatch_action(Box::new(crate::overlay::CommandPalette), cx)
        });
        vcx.run_until_parked();
        drag(&mut vcx);
        assert_eq!(active_text(cx, w).1, None);
    }

    /// A Markdown file dropped outside the canvas (here, the tab strip)
    /// opens too; an image there inserts nothing.
    #[gpui_kit::test]
    fn markdown_dropped_on_the_tabs_opens(cx: &mut TestAppContext) {
        use gpui_kit::{ExternalPaths, FileDropEvent, VisualTestContext};
        let d = tempfile::tempdir().unwrap();
        let doc = d.path().join("doc.md");
        fs::write(&doc, "hello\n").unwrap();
        let other = d.path().join("other.md");
        fs::write(&other, "x\n").unwrap();
        let img = d.path().join("pic.png");
        fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
        crate::ribbon::init_for_tests(cx);
        let w = cx.add_window({
            let doc = doc.clone();
            move |window, cx| crate::workspace::Workspace::new(None, vec![doc], window, cx)
        });
        let mut vcx = VisualTestContext::from_window(w.into(), cx);
        vcx.run_until_parked();
        let top = gpui_kit::point(gpui_kit::px(40.), gpui_kit::px(4.));
        vcx.simulate_event(FileDropEvent::Entered {
            position: top,
            paths: ExternalPaths([img.clone(), other.clone()].into_iter().collect()),
        });
        vcx.simulate_event(FileDropEvent::Submit { position: top });
        vcx.run_until_parked();
        let (names, first) = w
            .update(cx, |ws, _, cx| {
                let names: Vec<_> = ws.editors().map(|e| e.read(cx).file_name()).collect();
                (names, ws.editors().next().unwrap().read(cx).buffer.text())
            })
            .unwrap();
        assert_eq!(names, ["doc.md", "other.md"]);
        assert_eq!(first, "hello\n");
    }
    /// Image files copied in the file manager paste as images in place of
    /// the selection; a plain paste (Shift) pastes their text.
    #[gpui_kit::test]
    fn copied_image_files_paste_as_images(cx: &mut TestAppContext) {
        use gpui_kit::{ClipboardEntry, ClipboardItem, ClipboardString, ExternalPaths};
        cx.update(crate::bind_editor_keys);
        // The status bar's Notice has a gpui-kit button.
        crate::ribbon::init_for_tests(cx);
        let d = tempfile::tempdir().unwrap();
        let doc = d.path().join("doc.md");
        fs::write(&doc, "say hi\n").unwrap();
        let img = d.path().join("pic.png");
        fs::write(&img, crate::images::tests_png(2, 2)).unwrap();
        // A paste inserts: a Markdown file with the images is named as not
        // inserted, not opened.
        let notes = d.path().join("notes.md");
        fs::write(&notes, "# notes\n").unwrap();
        let w = cx.add_window({
            let doc = doc.clone();
            move |_, cx| {
                let mut e = Editor::open(Some(doc), cx.focus_handle());
                e.select_range(4..6);
                e
            }
        });
        let mut vcx = gpui_kit::VisualTestContext::from_window(w.into(), cx);
        w.update(&mut vcx, |e, window, cx| window.focus(&e.focus, cx))
            .unwrap();
        let item = ClipboardItem {
            entries: vec![
                ClipboardEntry::ExternalPaths(ExternalPaths(
                    [img.clone(), notes.clone()].into_iter().collect(),
                )),
                ClipboardEntry::String(ClipboardString::new("pic.png".into())),
            ],
        };
        let m = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        vcx.write_to_clipboard(item.clone());
        vcx.simulate_keystrokes(&format!("{m}-v"));
        vcx.run_until_parked();
        let (text, status) = w
            .update(&mut vcx, |e, _, _| {
                (e.buffer.text(), e.status.text().map(str::to_owned))
            })
            .unwrap();
        assert_eq!(text, "say ![pic](pic.png)\n");
        assert!(
            status
                .as_deref()
                .unwrap_or("")
                .starts_with("Not inserted: notes.md"),
            "{status:?}"
        );
        vcx.write_to_clipboard(item);
        vcx.simulate_keystrokes(&format!("{m}-shift-v"));
        vcx.run_until_parked();
        let text = w.update(&mut vcx, |e, _, _| e.buffer.text()).unwrap();
        assert_eq!(text, "say ![pic](pic.png)pic.png\n");
    }
}

/// Kept apart from `tests`: a property over the Editor, which needs a
/// GPUI test context, so its runner is driven by hand.
#[cfg(test)]
#[allow(clippy::string_slice)]
mod round_trip {
    use super::Spot;
    use crate::Editor;
    use gpui_kit::TestAppContext;
    use markaround_text::Buffer;
    use proptest::prelude::*;
    use proptest::test_runner::{Config, TestRunner};
    use std::cell::RefCell;

    /// Inserting images only inserts: the old text is a prefix and a
    /// suffix of the new, around one run holding the images, whose line
    /// breaks are the Document's. Undo gives back the bytes (ADR-0002).
    #[gpui_kit::test]
    fn image_inserts_only_insert(cx: &mut TestAppContext) {
        let cases = std::env::var("PROPTEST_CASES")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(500);
        let mut runner = TestRunner::new(Config::with_cases(cases));
        let w = cx.add_window(|_, cx| Editor::open(None, cx.focus_handle()));
        let cx = RefCell::new(cx);
        let strategy = (
            prop::collection::vec(
                prop::sample::select(vec![
                    "word", " ", "é", "\n", "\r\n", "- ", "> ", "## ", "```", "`", "    ", "<div>",
                ]),
                0..16,
            ),
            any::<bool>(),
            0usize..100,
            1usize..4,
            any::<bool>(),
        );
        runner
            .run(&strategy, |(parts, bom, at, n, paste)| {
                let mut bytes = if bom {
                    b"\xEF\xBB\xBF".to_vec()
                } else {
                    vec![]
                };
                bytes.extend_from_slice(parts.concat().as_bytes());
                let images: Vec<String> = ["![a](a.png)", "![b c](b%20c.png)", "![d](../d.svg)"]
                    .iter()
                    .take(n)
                    .map(|s| s.to_string())
                    .collect();
                let mut cx = cx.borrow_mut();
                w.update(&mut **cx, |e, _, _| {
                    e.buffer = Buffer::open(&bytes).unwrap();
                    e.live.reset();
                    e.move_to(0, false, false);
                    let mut o = at.min(e.buffer.len_bytes());
                    while !e.buffer.is_caret_boundary(o) {
                        o -= 1;
                    }
                    let spot = if paste {
                        e.move_to(o, false, false);
                        e.selection_spot()
                    } else {
                        Spot::At(o)
                    };
                    let old = e.buffer.text();
                    prop_assert!(e.insert_images(&images, spot));
                    let new = e.buffer.text();
                    let pre = old
                        .bytes()
                        .zip(new.bytes())
                        .take_while(|(a, b)| a == b)
                        .count();
                    let suf = old
                        .bytes()
                        .rev()
                        .zip(new.bytes().rev())
                        .take_while(|(a, b)| a == b)
                        .count();
                    prop_assert!(pre + suf >= old.len(), "{old:?} -> {new:?}");
                    // The inserted run, however the match is split.
                    let k = pre.min(old.len());
                    let added = &new[k..new.len() - (old.len() - k)];
                    for i in &images {
                        prop_assert!(added.contains(i.as_str()), "{added:?}");
                    }
                    let crlf = e.buffer.line_ending() == markaround_text::LineEnding::CrLf;
                    let breaks = added.matches('\n').count();
                    prop_assert_eq!(added.matches("\r\n").count(), if crlf { breaks } else { 0 });
                    e.undo();
                    prop_assert_eq!(e.buffer.save_bytes(), bytes.clone());
                    prop_assert!(!e.buffer.is_dirty());
                    Ok(())
                })
                .unwrap()
            })
            .unwrap();
    }
}
