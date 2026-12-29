//! Crash-recovery journal: unsaved work is written beside, never into, the
//! real file (PRD 4.1). The journal is a snapshot of the buffer's bytes.

use crate::Snapshot;
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

pub struct Journal {
    path: PathBuf,
    /// The Document's file, written in the journal so that a launch can
    /// find the Document again, as `path_bytes` has it; empty for an
    /// Untitled Document.
    doc: Vec<u8>,
}

/// A journal is this, the base hash (8 bytes), the length of the Document's
/// path (4 bytes), the path, then the text; numbers are little-endian.
const MAGIC: &[u8; 4] = b"MDJ2";
/// Before v0.1.8: as above, without the path and its length.
const MAGIC_1: &[u8; 4] = b"MDJ1";

/// The start of an Untitled Document's journal's file name.
const UNTITLED: &str = "untitled-";

/// Unsaved work recovered from a journal, with the hash of the file it was
/// based on. When that no longer matches the file, the user must choose.
#[derive(Debug, PartialEq, Eq)]
pub struct Recovered {
    pub base_hash: u64,
    pub bytes: Vec<u8>,
}

/// What a journal says before the text.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Head {
    pub(crate) base_hash: u64,
    /// The Document's file, if it is recorded.
    pub(crate) doc: Option<PathBuf>,
    /// The length of the text.
    pub(crate) len: u64,
}

/// Stable FNV-1a hash (journal file names and base-file fingerprints).
pub fn content_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, &b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    })
}

/// `path` as a journal records it: its own bytes on Unix, where it need not
/// be UTF-8. On Windows one with half a character in it (an unpaired
/// surrogate) is not recorded: its work waits for the file to be opened.
fn path_bytes(path: &Path) -> Vec<u8> {
    #[cfg(unix)]
    return std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()).to_vec();
    #[cfg(not(unix))]
    path.to_str().unwrap_or_default().into()
}

/// The path recorded as `bytes`; `None` if they can't be one.
fn path_from(bytes: Vec<u8>) -> Option<PathBuf> {
    #[cfg(unix)]
    return Some(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(bytes).into());
    #[cfg(not(unix))]
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

impl Journal {
    /// Journal for `doc`, stored in `dir` (created on first write).
    pub fn new(dir: &Path, doc: &Path) -> Self {
        let name = format!(
            "{:016x}.mdj",
            content_hash(doc.to_string_lossy().as_bytes())
        );
        Self {
            path: dir.join(name),
            doc: path_bytes(doc),
        }
    }

    /// A journal of its own, in `dir`, for an Untitled Document.
    pub fn untitled(dir: &Path) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // Unlike any other's, also one left behind by an earlier process.
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let name = format!(
            "{UNTITLED}{now:x}-{:x}-{:x}.mdj",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        Self {
            path: dir.join(name),
            doc: vec![],
        }
    }

    /// The journal in the file `path`, left by an earlier process.
    pub(crate) fn at(path: PathBuf) -> Self {
        Self { path, doc: vec![] }
    }

    /// Say in it, when next written, that it is for `doc`.
    pub(crate) fn belongs_to(&mut self, doc: &Path) {
        self.doc = path_bytes(doc);
    }

    pub(crate) fn is_untitled(&self) -> bool {
        self.path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(UNTITLED))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Atomically replace the journal with `text`'s bytes: write a temporary
    /// file, fsync it, then rename it over the journal. `base_hash` is
    /// `content_hash` of the file's bytes on disk when the edits started.
    /// One write at a time: `JournalWriter` sees to that.
    pub fn write(&self, base_hash: u64, text: &Snapshot) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            crate::files::private_dir(dir)?;
        }
        let tmp = self
            .path
            .with_extension(format!("{}.tmp", std::process::id()));
        // Left by a crash of an earlier process with this id.
        let _ = fs::remove_file(&tmp);
        let written = (|| {
            let mut f =
                io::BufWriter::with_capacity(1 << 16, crate::files::create_new(&tmp, true)?);
            f.write_all(MAGIC)?;
            f.write_all(&base_hash.to_le_bytes())?;
            // No path is that long: an empty one is as good as none.
            let (len, doc) = match u32::try_from(self.doc.len()) {
                Ok(n) => (n, self.doc.as_slice()),
                Err(_) => (0, &[][..]),
            };
            f.write_all(&len.to_le_bytes())?;
            f.write_all(doc)?;
            for chunk in text.saved_chunks() {
                f.write_all(chunk)?;
            }
            f.flush()?;
            f.get_ref().sync_all()?;
            drop(f);
            fs::rename(&tmp, &self.path)
        })();
        if written.is_err() {
            // Best effort: on a full disk, half a journal takes up room.
            let _ = fs::remove_file(&tmp);
        }
        written
    }

    /// Recovered work, if a well-formed journal exists. A malformed journal
    /// reads as absent.
    pub fn read(&self) -> io::Result<Option<Recovered>> {
        let Some((mut f, head)) = self.open()? else {
            return Ok(None);
        };
        let mut bytes = vec![];
        f.read_to_end(&mut bytes)?;
        Ok(Some(Recovered {
            base_hash: head.base_hash,
            bytes,
        }))
    }

    /// What the journal says before the text, without reading that.
    pub(crate) fn head(&self) -> io::Result<Option<Head>> {
        Ok(self.open()?.map(|(_, head)| head))
    }

    /// The journal read up to its text. `None` if there is none, or it is
    /// malformed.
    fn open(&self) -> io::Result<Option<(fs::File, Head)>> {
        let mut f = match fs::File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut left = f.metadata()?.len();
        let head = Self::read_head(&mut f, &mut left)?;
        Ok(head.map(|head| (f, head)))
    }

    /// `left` is how many bytes the file has from here on: nothing is read,
    /// nor room made for it, past that.
    fn read_head(f: &mut fs::File, left: &mut u64) -> io::Result<Option<Head>> {
        let mut take = |n: u64| -> io::Result<Option<Vec<u8>>> {
            if n > *left {
                return Ok(None);
            }
            let mut bytes = vec![];
            *left -= n;
            let got = io::Read::take(&mut *f, n).read_to_end(&mut bytes)?;
            Ok((got as u64 == n).then_some(bytes))
        };
        let magic = take(4)?;
        let has_path = match magic.as_deref() {
            Some(m) if m == MAGIC => true,
            Some(m) if m == MAGIC_1 => false,
            _ => return Ok(None),
        };
        let Some(Ok(hash)) = take(8)?.map(<[u8; 8]>::try_from) else {
            return Ok(None);
        };
        let mut doc = None;
        if has_path {
            let Some(Ok(len)) = take(4)?.map(<[u8; 4]>::try_from) else {
                return Ok(None);
            };
            let Some(path) = take(u32::from_le_bytes(len).into())?.map(path_from) else {
                return Ok(None);
            };
            let Some(path) = path else { return Ok(None) };
            doc = (!path.as_os_str().is_empty()).then_some(path);
        }
        Ok(Some(Head {
            base_hash: u64::from_le_bytes(hash),
            doc,
            len: *left,
        }))
    }

    /// Remove the journal (after a save or a confirmed discard).
    pub fn clear(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(bytes: &[u8]) -> Snapshot {
        crate::Buffer::open(bytes).unwrap().snapshot()
    }

    /// Unsaved text of a private file is not for others to read.
    #[cfg(unix)]
    #[test]
    fn a_journal_is_the_users_alone() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("state/journal");
        let j = Journal::new(&dir, Path::new("/x/a.md"));
        // As a crash leaves it: open to others, and in the way.
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let tmp = j
            .path()
            .with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&tmp, "x").unwrap();
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644)).unwrap();
        j.write(0, &snapshot(b"secret")).unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&dir), mode(j.path())), (0o700, 0o600));
        assert_eq!(j.read().unwrap().unwrap().bytes, b"secret");
    }

    #[test]
    fn write_read_clear_leaves_document_alone() {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("a.md");
        fs::write(&doc, b"saved").unwrap();
        let j = Journal::new(&dir.path().join("journal"), &doc);
        assert_eq!(j.read().unwrap(), None);
        let base = content_hash(b"saved");
        // Every byte comes back, the byte order marks included.
        let odd = b"\xEF\xBB\xBFunsaved \xEF\xBB\xBF\r\n\r";
        j.write(base, &snapshot(odd)).unwrap();
        assert_eq!(j.read().unwrap().unwrap().bytes, odd);
        j.write(base, &snapshot(b"unsaved 2")).unwrap();
        let r = j.read().unwrap().unwrap();
        assert_eq!((r.base_hash, r.bytes.as_slice()), (base, &b"unsaved 2"[..]));
        // Cut short anywhere before the text, it is none.
        let whole = fs::read(j.path()).unwrap();
        let text = whole.len() - b"unsaved 2".len();
        for n in 0..=text {
            fs::write(j.path(), &whole[..n]).unwrap();
            let read = j.read().unwrap().map(|r| r.bytes);
            assert_eq!(read, (n == text).then(Vec::new), "{n}");
        }
        fs::write(j.path(), b"garbage").unwrap();
        assert_eq!(j.read().unwrap(), None);
        assert_eq!(fs::read(&doc).unwrap(), b"saved");
        j.clear().unwrap();
        j.clear().unwrap();
        assert_eq!(j.read().unwrap(), None);
        let other = Journal::new(dir.path(), &dir.path().join("b.md"));
        assert_ne!(other.path().file_name(), j.path().file_name());
    }
}
