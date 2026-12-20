//! Recovery journals left behind by a MarkAround that ended without closing
//! its Documents: found at the next launch, so that their unsaved work comes
//! back by itself (PRD 4.1).
//!
//! The journals of another MarkAround still running are not left behind.
//! Each holds a lock in the journal folder for as long as it runs, however
//! it ends, and only one that finds nobody else there looks for journals.

use crate::journal::Journal;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

/// In the journal folder: locked by every MarkAround running.
const LOCK: &str = "lock";
/// In the journal folder: work is being brought back (`Trial`).
const TRIAL: &str = "reopening";

/// The unsaved work of one Document.
pub struct LeftBehind {
    pub journal: Journal,
    /// Its file; `None` for an Untitled Document.
    pub doc: Option<PathBuf>,
}

/// This process's hold on the journal folder: while it lives, no other
/// takes the journals here as left behind.
pub struct Hold(#[allow(dead_code)] File);

/// What was left in a journal folder.
#[derive(Default)]
pub struct Found {
    /// Oldest first.
    pub work: Vec<LeftBehind>,
    /// The launch before this one tried to bring work back and ended while
    /// at it: it must not be tried again at once, or what ended it could
    /// keep the app from ever starting.
    pub failed_last_time: bool,
}

/// Marks in the journal folder that work is being brought back. Finish it
/// once the app has shown that it runs with that work open.
pub struct Trial(PathBuf);

impl Trial {
    pub fn begin(dir: &Path) -> io::Result<Self> {
        let at = dir.join(TRIAL);
        fs::write(&at, b"")?;
        Ok(Self(at))
    }

    pub fn finish(&self) -> io::Result<()> {
        match fs::remove_file(&self.0) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// Take hold of the journal folder `dir`, and find the work left there if
/// no other MarkAround holds it.
pub fn take(dir: &Path) -> io::Result<(Hold, Found)> {
    fs::create_dir_all(dir)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK))?;
    let mut found = Found::default();
    match lock.try_lock() {
        Ok(()) => {
            found.work = find(dir)?;
            found.failed_last_time = !found.work.is_empty() && dir.join(TRIAL).exists();
            Trial(dir.join(TRIAL)).finish()?;
            lock.unlock()?;
        }
        Err(fs::TryLockError::WouldBlock) => {}
        Err(fs::TryLockError::Error(e)) => return Err(e),
    }
    // Held by no one alone now, but for the moment in which another launch
    // looks for journals itself.
    match lock.try_lock_shared() {
        Err(fs::TryLockError::Error(e)) => Err(e),
        _ => Ok((Hold(lock), found)),
    }
}

/// The journals in `dir` with work to bring back. One that holds what its
/// file does, or nothing, is removed: a crash came between a save and its
/// removal. One that can't be read, or doesn't say which file it belongs
/// to (those before v0.1.8), stays for when that file is opened.
fn find(dir: &Path) -> io::Result<Vec<LeftBehind>> {
    let mut found = vec![];
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if path.extension().is_none_or(|e| e != "mdj") {
            continue;
        }
        let journal = Journal::at(path);
        let Ok(Some(head)) = journal.head() else {
            continue;
        };
        let doc = match head.doc {
            Some(doc) if doc.is_absolute() => Some(doc),
            None if journal.is_untitled() => None,
            _ => continue,
        };
        let redundant = match doc.as_deref().map(fs::metadata) {
            // Only a file as long as the work can hold the same.
            Some(Ok(m)) => {
                m.is_file() && m.len() == head.len && {
                    let doc = doc.as_deref().unwrap_or(Path::new(""));
                    matches!(
                        (fs::read(doc), journal.read()),
                        (Ok(saved), Ok(Some(work))) if saved == work.bytes
                    )
                }
            }
            Some(Err(_)) | None => head.len == 0,
        };
        if redundant {
            // Left there, it is found redundant again next time.
            let _ = journal.clear();
            continue;
        }
        let written = entry.metadata().and_then(|m| m.modified()).ok();
        found.push((written, LeftBehind { journal, doc }));
    }
    found.sort_by_key(|(written, _)| *written);
    Ok(found.into_iter().map(|(_, l)| l).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::journal::content_hash;
    use crate::Buffer;

    fn write(j: &Journal, base: &[u8], work: &[u8]) {
        let text = Buffer::open(work).unwrap().snapshot();
        j.write(content_hash(base), &text).unwrap();
    }

    /// (file, work) of what is found, by work.
    fn found(dir: &Path) -> Vec<(Option<PathBuf>, String)> {
        let (_hold, found) = take(dir).unwrap();
        let mut all: Vec<_> = found
            .work
            .into_iter()
            .map(|l| {
                let work = l.journal.read().unwrap().unwrap().bytes;
                (l.doc, String::from_utf8(work).unwrap())
            })
            .collect();
        all.sort_by(|a, b| a.1.cmp(&b.1));
        all
    }

    #[test]
    fn work_left_in_files_and_untitled_documents_is_found() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("journal");
        assert_eq!(found(&dir), [], "also when the folder is new");
        let (a, gone) = (d.path().join("a é.md"), d.path().join("gone.md"));
        fs::write(&a, b"base").unwrap();
        write(&Journal::new(&dir, &a), b"base", b"1 a");
        write(&Journal::new(&dir, &gone), b"base", b"2 gone");
        write(&Journal::untitled(&dir), b"", b"3 untitled");
        write(&Journal::untitled(&dir), b"", b"4 untitled");
        // What is there but not work: other files, half a write, garbage,
        // and a journal that says it is longer than it is.
        fs::write(dir.join("x.stale"), b"MDJ2").unwrap();
        fs::write(dir.join("y.123.tmp"), b"MDJ2").unwrap();
        fs::write(dir.join("untitled-bad.mdj"), b"garbage").unwrap();
        let mut long = b"MDJ2\0\0\0\0\0\0\0\0".to_vec();
        long.extend(u32::MAX.to_le_bytes());
        fs::write(dir.join("untitled-long.mdj"), long).unwrap();
        let want = [
            (Some(a), "1 a".to_string()),
            (Some(gone), "2 gone".to_string()),
            (None, "3 untitled".to_string()),
            (None, "4 untitled".to_string()),
        ];
        assert_eq!(found(&dir), want);
        assert_eq!(found(&dir), want, "looking changes nothing");
        assert!(dir.join("untitled-bad.mdj").exists());
        assert!(dir.join("untitled-long.mdj").exists());
    }

    #[test]
    fn a_journal_with_nothing_unsaved_is_removed() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("journal");
        let a = d.path().join("a.md");
        fs::write(&a, b"saved").unwrap();
        let (same, empty) = (Journal::new(&dir, &a), Journal::untitled(&dir));
        write(&same, b"base", b"saved");
        write(&empty, b"", b"");
        assert_eq!(found(&dir), []);
        assert!(!same.path().exists() && !empty.path().exists());
        // As long as the file, but not the same.
        write(&same, b"base", b"SAVED");
        assert_eq!(found(&dir), [(Some(a), "SAVED".to_string())]);
    }

    /// A journal from before v0.1.8 doesn't say which file it is for: it
    /// waits for that file to be opened.
    #[test]
    fn an_older_journal_is_left_for_its_file() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.md");
        let j = Journal::new(d.path(), &a);
        let mut old = b"MDJ1".to_vec();
        old.extend(7u64.to_le_bytes());
        old.extend(b"work");
        fs::write(j.path(), old).unwrap();
        assert_eq!(found(d.path()), []);
        let work = j.read().unwrap().unwrap();
        assert_eq!((work.base_hash, &work.bytes[..]), (7, &b"work"[..]));
    }

    #[test]
    fn journals_of_a_running_app_are_not_left_behind() {
        let d = tempfile::tempdir().unwrap();
        let (first, _) = take(d.path()).unwrap();
        write(&Journal::untitled(d.path()), b"", b"still open");
        let (second, f) = take(d.path()).unwrap();
        assert_eq!(f.work.len(), 0);
        // The second still has it when the first ends.
        drop(first);
        assert_eq!(found(d.path()), []);
        drop(second);
        assert_eq!(found(d.path()).len(), 1);
    }

    /// Work that crashes the app when it is opened must not do so at every
    /// launch.
    #[test]
    fn work_is_not_brought_back_right_after_that_failed() {
        let d = tempfile::tempdir().unwrap();
        write(&Journal::untitled(d.path()), b"", b"work");
        let failed = || take(d.path()).unwrap().1.failed_last_time;
        assert!(!failed());
        let trial = Trial::begin(d.path()).unwrap();
        assert!(failed(), "it ended before the trial did");
        assert!(!failed(), "then it is tried again");
        Trial::begin(d.path()).unwrap().finish().unwrap();
        trial.finish().unwrap();
        assert!(!failed());
    }
}
