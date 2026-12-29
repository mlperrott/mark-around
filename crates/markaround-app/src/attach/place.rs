//! Placing an image for linking: a file linked where it is or copied, and
//! the bytes of a pasted image written to a file.

use super::*;

/// Place each image of `paths` by `plan`: copy it if it must be, and work
/// out its link. Reads and writes files: run it off the UI thread. An
/// error says which file and why.
pub(super) fn place_all(paths: &[PathBuf], plan: &Plan) -> Vec<Result<Placed, String>> {
    paths.iter().map(|p| place(p, plan)).collect()
}

pub(super) fn shown(p: &Path) -> String {
    p.file_name()
        .map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into())
}

pub(super) fn place(src: &Path, plan: &Plan) -> Result<Placed, String> {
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
pub(super) fn encode_png(img: ::image::DynamicImage, cap: u64) -> Result<Vec<u8>, String> {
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
pub(super) fn place_bytes(img: &Image, stamp: &str, plan: &Plan) -> Result<Placed, String> {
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
    let bytes =
        crate::images::contain(|| pasted_bytes(img, crate::images::MAX_FILE)).map_err(why)?;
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
