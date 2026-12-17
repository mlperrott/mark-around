//! Writing an image into a folder under a free name, never over another
//! file.

use super::*;
use std::io::{Read as _, Write as _};

/// The most copies of one name tried before giving up (`name-9999.png`).
pub(super) const MAX_NAMES: u32 = 10_000;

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
pub(super) fn copy_into(src: &Path, dropped: &Path, dir: &Path) -> std::io::Result<PathBuf> {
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
pub(super) struct Temp(pub(super) PathBuf);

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
    pub(super) fn of_bytes(bytes: &[u8], dir: &Path) -> std::io::Result<Self> {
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
pub(super) fn publish(tmp: &Path, to: &Path, links: &mut bool) -> std::io::Result<()> {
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
