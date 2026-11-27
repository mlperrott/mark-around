//! Crash-recovery journal: unsaved work is written beside, never into, the
//! real file (PRD 4.1). The journal is a snapshot of the buffer's bytes.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub struct Journal {
    path: PathBuf,
}

/// Stable FNV-1a hash so a document maps to the same journal across runs.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |h, &b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    })
}

impl Journal {
    /// Journal for `doc`, stored in `dir` (created on first write).
    pub fn new(dir: &Path, doc: &Path) -> Self {
        let name = format!("{:016x}.mdj", fnv1a(doc.to_string_lossy().as_bytes()));
        Self {
            path: dir.join(name),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Atomically replace the journal with `bytes` (write temp, then rename).
    pub fn write(&self, bytes: &[u8]) -> io::Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("tmp");
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, &self.path)
    }

    /// Recovered bytes, if a journal exists.
    pub fn read(&self) -> io::Result<Option<Vec<u8>>> {
        match fs::read(&self.path) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Remove the journal (after a save or a clean close).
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

    #[test]
    fn write_read_clear_leaves_document_alone() {
        let dir = tempfile::tempdir().unwrap();
        let doc = dir.path().join("a.md");
        fs::write(&doc, b"saved").unwrap();
        let j = Journal::new(&dir.path().join("journal"), &doc);
        assert_eq!(j.read().unwrap(), None);
        j.write(b"unsaved \xEF\xBB\xBF\r\n").unwrap();
        j.write(b"unsaved 2").unwrap();
        assert_eq!(j.read().unwrap().unwrap(), b"unsaved 2");
        assert_eq!(fs::read(&doc).unwrap(), b"saved");
        j.clear().unwrap();
        j.clear().unwrap();
        assert_eq!(j.read().unwrap(), None);
        let other = Journal::new(dir.path(), &dir.path().join("b.md"));
        assert_ne!(other.path().file_name(), j.path().file_name());
    }
}
