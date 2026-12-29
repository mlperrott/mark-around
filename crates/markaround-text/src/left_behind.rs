//! Recovery journals left behind by a MarkAround that ended without closing
//! its Documents: found at the next launch, so that their unsaved work comes
//! back by itself (PRD 4.1).
//!
//! The journals of another MarkAround still running are not left behind.
//! Each holds a lock in the journal folder for as long as it runs, however
//! it ends, and only one that finds nobody else there looks for journals.

use crate::journal::{content_hash, Journal};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

/// In the journal folder: locked by every MarkAround running.
const LOCK: &str = "lock";
/// In the journal folder: locked by the one that is looking for journals.
const LOOKING: &str = "looking";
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
    /// With work to bring back now: the mark that it is being tried, or why
    /// it could not be made.
    pub trial: Option<io::Result<Trial>>,
}

/// Marks in the journal folder that work is being brought back. Finish it
/// once the app has shown that it runs with that work open.
#[derive(Debug)]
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
/// no other MarkAround holds it. Launches do this one at a time: between
/// looking for the work and sharing the hold, no other may look, or both
/// would open it.
pub fn take(dir: &Path) -> io::Result<(Hold, Found)> {
    crate::files::private_dir(dir)?;
    let open = |name| {
        File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(name))
    };
    let looking = open(LOOKING)?;
    looking.lock()?;
    let lock = open(LOCK)?;
    let mut found = Found::default();
    match lock.try_lock() {
        Ok(()) => {
            found.work = find(dir)?;
            found.failed_last_time = !found.work.is_empty() && dir.join(TRIAL).exists();
            Trial(dir.join(TRIAL)).finish()?;
            if !found.work.is_empty() && !found.failed_last_time {
                found.trial = Some(Trial::begin(dir));
            }
            lock.unlock()?;
        }
        Err(fs::TryLockError::WouldBlock) => {}
        Err(fs::TryLockError::Error(e)) => return Err(e),
    }
    // Only the one looking ever holds it alone, so this does not wait.
    lock.lock_shared()?;
    Ok((Hold(lock), found))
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
        let mut journal = Journal::at(path);
        let Ok(Some(head)) = journal.head() else {
            continue;
        };
        let doc = match head.doc {
            Some(doc) if doc.is_absolute() => {
                journal.belongs_to(&doc);
                Some(doc)
            }
            None if journal.is_untitled() => None,
            _ => continue,
        };
        let nothing = head.len == 0 && head.base_hash == content_hash(b"");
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
            // A file not created yet; not one that can't be looked at, or
            // whose text was all deleted before it went.
            Some(Err(e)) => nothing && e.kind() == io::ErrorKind::NotFound,
            None => head.len == 0,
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

    /// Found by the Codex review: a path that is not UTF-8 was not recorded,
    /// and its Document not reopened.
    #[cfg(unix)]
    #[test]
    fn work_for_a_path_that_is_not_utf8_is_found() {
        use std::os::unix::ffi::OsStrExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("journal");
        // Not made: macOS allows no such name.
        let doc = d.path().join(std::ffi::OsStr::from_bytes(b"caf\xe9.md"));
        write(&Journal::new(&dir, &doc), b"base", b"work");
        assert_eq!(found(&dir), [(Some(doc), "work".to_string())]);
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
        // Text the user deleted from a file that is gone, or can't be
        // looked at, is work too; a new file's nothing is not.
        let gone = d.path().join("gone.md");
        let emptied = Journal::new(&dir, &gone);
        write(&emptied, b"base", b"");
        assert_eq!(found(&dir), [(Some(gone), String::new())]);
        write(&emptied, b"", b"");
        assert_eq!(found(&dir), []);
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
        let launch = || take(d.path()).unwrap().1;
        let first = launch();
        assert!(!first.failed_last_time && first.trial.is_some());
        let second = launch();
        assert!(second.failed_last_time, "it ended before the trial did");
        assert!(second.trial.is_none());
        let third = launch();
        assert!(!third.failed_last_time, "then it is tried again");
        third.trial.unwrap().unwrap().finish().unwrap();
        assert!(!launch().failed_last_time);
    }

    /// Neon: of launches at the same moment, one finds the work, and each
    /// holds the folder after.
    #[test]
    fn launches_at_once_find_the_work_once() {
        let d = tempfile::tempdir().unwrap();
        for _ in 0..20 {
            write(&Journal::untitled(d.path()), b"", b"work");
            let taken: Vec<_> = std::thread::scope(|s| {
                let all: Vec<_> = (0..6)
                    .map(|_| s.spawn(|| take(d.path()).unwrap()))
                    .collect();
                all.into_iter().map(|t| t.join().unwrap()).collect()
            });
            let finders = taken.iter().filter(|(_, f)| !f.work.is_empty());
            assert_eq!(finders.count(), 1);
            for (hold, _) in taken {
                assert_eq!(take(d.path()).unwrap().1.work.len(), 0);
                drop(hold);
            }
            for l in take(d.path()).unwrap().1.work {
                l.journal.clear().unwrap();
            }
        }
    }
}
