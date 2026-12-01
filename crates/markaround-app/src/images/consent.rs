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

#[derive(Debug, Default)]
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

    /// Remote images may load in the Document at `doc` (canonical), in
    /// the Folder at `folder` (canonical), if any.
    pub(crate) fn allows(&self, doc: Option<&Path>, folder: Option<&Path>) -> bool {
        self.global
            || doc.is_some_and(|d| {
                self.files.contains(d) || self.folders.iter().any(|f| d.starts_with(f))
            })
            || folder.is_some_and(|f| self.folders.contains(f))
    }

    /// Remember an "always" answer, and write the file.
    pub(crate) fn allow(&mut self, scope: Scope) -> io::Result<()> {
        match scope {
            Scope::File(p) => {
                self.files.insert(p);
            }
            Scope::Folder(p) => {
                self.folders.insert(p);
            }
            Scope::Global => self.global = true,
        }
        self.save()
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
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, out)?;
        std::fs::rename(&tmp, path)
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
        assert!(!s.allows(None, None));
        s.allow(Scope::Global).unwrap();
        assert!(s.allows(None, None));
        assert!(s.allows(Some(Path::new("/elsewhere/x.md")), None));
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
    fn an_unreadable_file_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        // A directory where the file should be.
        let (s, err) = ConsentStore::load(dir.path().to_path_buf());
        assert!(err.is_some());
        assert!(!s.allows(None, None));
    }
}
