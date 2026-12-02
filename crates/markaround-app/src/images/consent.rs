//! Where remote images may load (PRD 4.3): the user's "always" answers,
//! for one file, for one Folder, or everywhere, kept in a small text file
//! in the state directory. "Once" answers live with the open Document and
//! are never written.
//!
//! The file holds one entry per line: `global`, `file <path>` or
//! `folder <path>`, the path with `%`, CR and LF escaped. Unknown lines
//! are kept as they are, so an older build does not drop a newer one's
//! entries.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// What an "always" answer covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Scope {
    /// This file (a canonical path).
    File(PathBuf),
    /// Every file inside this Folder (its canonical root).
    Folder(PathBuf),
    /// Every Document.
    Global,
}

/// Where the answers are kept: `remote-images` in the state directory.
pub(crate) fn default_path() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir()
            .join(format!("markaround-test-consent-{}", std::process::id()));
    }
    crate::state_dir().join("remote-images")
}

#[derive(Debug, Default, Clone)]
pub(crate) struct ConsentStore {
    /// Where it is kept; None keeps it in memory only.
    path: Option<PathBuf>,
    global: bool,
    files: BTreeSet<PathBuf>,
    folders: BTreeSet<PathBuf>,
    other: Vec<String>,
}

fn escape(p: &Path) -> String {
    p.to_string_lossy()
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

impl ConsentStore {
    /// The answers kept at `path`. A missing file holds none; an
    /// unreadable one is reported, and nothing loads until the user
    /// answers again.
    pub(crate) fn load(path: PathBuf) -> (Self, Option<io::Error>) {
        let mut s = Self {
            path: Some(path.clone()),
            ..Self::default()
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (s, None),
            Err(e) => return (s, Some(e)),
        };
        for line in text.lines() {
            let path = |p: &str| PathBuf::from(crate::live::percent_decode(p));
            match line.split_once(' ') {
                _ if line == "global" => s.global = true,
                Some(("file", p)) => {
                    s.files.insert(path(p));
                }
                Some(("folder", p)) => {
                    s.folders.insert(path(p));
                }
                _ if line.is_empty() => {}
                _ => s.other.push(line.to_string()),
            }
        }
        (s, None)
    }

    /// Remote images may load in the Document at `doc` (canonical; None
    /// if untitled), open in the window of the Folder at `folder`
    /// (canonical), if any. A Folder's answer covers the files inside it,
    /// and untitled Documents in its window; not a file from elsewhere
    /// that happens to be open in that window.
    pub(crate) fn allows(&self, doc: Option<&Path>, folder: Option<&Path>) -> bool {
        self.global
            || match doc {
                Some(d) => self.files.contains(d) || self.folders.iter().any(|f| d.starts_with(f)),
                None => folder.is_some_and(|f| self.folders.contains(f)),
            }
    }

    /// Remember an "always" answer, and write the file. If it cannot be
    /// written, nothing is remembered.
    pub(crate) fn allow(&mut self, scope: Scope) -> io::Result<()> {
        let mut next = self.clone();
        match scope {
            Scope::File(p) => {
                next.files.insert(p);
            }
            Scope::Folder(p) => {
                next.folders.insert(p);
            }
            Scope::Global => next.global = true,
        }
        next.save()?;
        *self = next;
        Ok(())
    }

    /// Take back every "always" answer that lets remote images load in
    /// the Document at `doc`, in the window of the Folder at `folder` (as
    /// `allows` takes them): its file's, any Folder's it is inside, and the
    /// global one. Returns what was taken back, and writes the file if
    /// anything was. If it cannot be written, nothing changes.
    pub(crate) fn revoke(
        &mut self,
        doc: Option<&Path>,
        folder: Option<&Path>,
    ) -> io::Result<Vec<Scope>> {
        let mut next = self.clone();
        let mut gone = vec![];
        if next.global {
            next.global = false;
            gone.push(Scope::Global);
        }
        let covers = |f: &PathBuf| match doc {
            Some(d) => d.starts_with(f),
            None => Some(f.as_path()) == folder,
        };
        let (out, keep): (BTreeSet<PathBuf>, _) = next.folders.into_iter().partition(covers);
        next.folders = keep;
        gone.extend(out.into_iter().map(Scope::Folder));
        if let Some(d) = doc.filter(|d| next.files.remove(*d)) {
            gone.push(Scope::File(d.to_path_buf()));
        }
        if !gone.is_empty() {
            next.save()?;
            *self = next;
        }
        Ok(gone)
    }

    fn save(&self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut out = String::from("");
        if self.global {
            out.push_str("global\n");
        }
        for f in &self.folders {
            out.push_str(&format!("folder {}\n", escape(f)));
        }
        for f in &self.files {
            out.push_str(&format!("file {}\n", escape(f)));
        }
        for l in &self.other {
            out.push_str(l);
            out.push('\n');
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Written aside, then moved over: a crash never leaves half a file.
        // The name is this write's own, so two never share one.
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("tmp.{}.{n}", std::process::id()));
        let r = std::fs::write(&tmp, out).and_then(|()| std::fs::rename(&tmp, path));
        if r.is_err() {
            // Best effort: what is left is only a stray temporary file.
            std::fs::remove_file(&tmp).ok();
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes() {
        let mut s = ConsentStore::default();
        let doc = Path::new("/n/f/a.md");
        assert!(!s.allows(Some(doc), Some(Path::new("/n/f"))));
        s.allow(Scope::File("/n/f/a.md".into())).unwrap();
        assert!(s.allows(Some(doc), None));
        assert!(!s.allows(Some(Path::new("/n/f/b.md")), None));
        s.allow(Scope::Folder("/n/g".into())).unwrap();
        assert!(s.allows(Some(Path::new("/n/g/deep/c.md")), None));
        assert!(
            s.allows(None, Some(Path::new("/n/g"))),
            "an untitled tab of the Folder"
        );
        // A sibling whose name starts the same is not inside.
        assert!(!s.allows(Some(Path::new("/n/gg/c.md")), None));
        // A file from elsewhere, open in the Folder's window, is not.
        assert!(!s.allows(Some(Path::new("/elsewhere/x.md")), Some(Path::new("/n/g"))));
        assert!(!s.allows(None, None));
        s.allow(Scope::Global).unwrap();
        assert!(s.allows(None, None));
        assert!(s.allows(Some(Path::new("/elsewhere/x.md")), None));
    }

    #[test]
    fn revoking_takes_back_every_answer_that_covers_the_document() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remote-images");
        let (mut s, _) = ConsentStore::load(path.clone());
        let doc = Path::new("/n/f/deep/a.md");
        s.allow(Scope::File(doc.into())).unwrap();
        s.allow(Scope::File("/n/f/b.md".into())).unwrap();
        s.allow(Scope::Folder("/n/f".into())).unwrap();
        s.allow(Scope::Folder("/n/f/deep".into())).unwrap();
        s.allow(Scope::Folder("/n/g".into())).unwrap();
        s.allow(Scope::Global).unwrap();
        let gone = s.revoke(Some(doc), Some(Path::new("/n/f"))).unwrap();
        assert_eq!(
            gone,
            [
                Scope::Global,
                Scope::Folder("/n/f".into()),
                Scope::Folder("/n/f/deep".into()),
                Scope::File(doc.into()),
            ]
        );
        assert!(!s.allows(Some(doc), Some(Path::new("/n/f"))));
        // Answers for other files and Folders stay, on disk too.
        let (kept, _) = ConsentStore::load(path.clone());
        assert!(!kept.allows(Some(doc), None));
        assert!(kept.allows(Some(Path::new("/n/f/b.md")), None));
        assert!(kept.allows(Some(Path::new("/n/g/c.md")), None));
        // Nothing left to take back: nothing is written.
        std::fs::remove_file(&path).unwrap();
        assert!(s.revoke(Some(doc), None).unwrap().is_empty());
        assert!(!path.exists());
        // An untitled Document: its window's Folder.
        s.allow(Scope::Folder("/n/h".into())).unwrap();
        assert_eq!(
            s.revoke(None, Some(Path::new("/n/h"))).unwrap(),
            [Scope::Folder("/n/h".into())]
        );
        assert!(!s.allows(None, Some(Path::new("/n/h"))));
        assert!(s.allows(Some(Path::new("/n/g/c.md")), None));
    }

    #[test]
    fn a_revoke_that_cannot_be_saved_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remote-images");
        let (mut s, _) = ConsentStore::load(path.clone());
        s.allow(Scope::Global).unwrap();
        // The file's place is taken by a directory that is not empty.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("x"), "").unwrap();
        assert!(s.revoke(None, None).is_err());
        assert!(s.allows(None, None));
    }

    #[test]
    fn answers_persist() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/remote-images");
        let (mut s, err) = ConsentStore::load(path.clone());
        assert!(err.is_none(), "a missing file is no error");
        let odd = PathBuf::from("/n/100%\nodd.md");
        s.allow(Scope::File(odd.clone())).unwrap();
        s.allow(Scope::Folder("/n/f".into())).unwrap();
        std::fs::write(
            &path,
            std::fs::read_to_string(&path).unwrap() + "future thing\n",
        )
        .unwrap();
        let (mut s, _) = ConsentStore::load(path.clone());
        assert!(s.allows(Some(&odd), None));
        assert!(s.allows(Some(Path::new("/n/f/x.md")), None));
        assert!(!s.allows(None, None));
        s.allow(Scope::Global).unwrap();
        let (s, _) = ConsentStore::load(path.clone());
        assert!(s.allows(None, None));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("future thing\n"), "unknown lines are kept");
        assert!(text.contains("file /n/100%25%0Aodd.md\n"));
    }

    #[test]
    fn an_answer_that_cannot_be_saved_is_not_remembered() {
        let dir = tempfile::tempdir().unwrap();
        // The state directory's place is taken by a file.
        std::fs::write(dir.path().join("state"), "").unwrap();
        let (mut s, _) = ConsentStore::load(dir.path().join("state/remote-images"));
        assert!(s.allow(Scope::Global).is_err());
        assert!(!s.allows(None, None));
        // And a rename that fails leaves no temporary file behind.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remote-images");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("x"), "").unwrap();
        let mut s = ConsentStore {
            path: Some(path.clone()),
            ..ConsentStore::default()
        };
        assert!(s.allow(Scope::Global).is_err());
        assert!(!s.allows(None, None));
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
        assert_eq!(left.len(), 1, "only the directory in the file's place");
    }

    #[test]
    fn an_unreadable_file_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        // A directory where the file should be.
        let (s, err) = ConsentStore::load(dir.path().to_path_buf());
        assert!(err.is_some());
        assert!(!s.allows(None, None));
    }
}
