//! Crash-recovery journal: unsaved work is written beside, never into, the
//! real file (PRD 4.1). The journal is a snapshot of the buffer's bytes.

use crate::Snapshot;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub struct Journal {
    path: PathBuf,
}

const MAGIC: &[u8; 4] = b"MDJ1";

/// Unsaved work recovered from a journal, with the hash of the file it was
/// based on. Only offer it for recovery when that still matches the file.
#[derive(Debug, PartialEq, Eq)]
pub struct Recovered {
    pub base_hash: u64,
    pub bytes: Vec<u8>,
}

/// Stable FNV-1a hash (journal file names and base-file fingerprints).
pub fn content_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, &b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    })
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
        }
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
            fs::create_dir_all(dir)?;
        }
        let tmp = self
            .path
            .with_extension(format!("{}.tmp", std::process::id()));
        let written = (|| {
            let mut f = io::BufWriter::with_capacity(1 << 16, fs::File::create(&tmp)?);
            f.write_all(MAGIC)?;
            f.write_all(&base_hash.to_le_bytes())?;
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
        let raw = match fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        // Header: magic, then the base hash; anything shorter or different
        // reads as absent.
        let parsed = raw.strip_prefix(MAGIC).and_then(|rest| {
            let (hash, bytes) = rest.split_first_chunk::<8>()?;
            Some(Recovered {
                base_hash: u64::from_le_bytes(*hash),
                bytes: bytes.to_vec(),
            })
        });
        Ok(parsed)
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
