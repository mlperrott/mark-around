//! A Folder's file tree (PRD 4.2), without any UI.
//!
//! Directories are listed lazily: only the root and the directories the user
//! has expanded are read, both when expanded and on every refresh. A Folder
//! of thousands of files therefore costs only what is on screen. The tree
//! shows every file; only `.md` files open in the editor.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

impl Entry {
    /// Only Markdown files open in the editor.
    pub(crate) fn opens(&self) -> bool {
        !self.is_dir && is_markdown(&self.path)
    }
}

pub(crate) fn is_markdown(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

/// A directory's entries, or why it couldn't be read.
pub(crate) type Listing = Result<Vec<Entry>, String>;

/// One visible line of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub depth: usize,
    pub entry: Entry,
    pub expanded: bool,
    /// Set on an expanded directory that couldn't be read.
    pub error: Option<String>,
}

pub(crate) struct FolderTree {
    root: PathBuf,
    expanded: BTreeSet<PathBuf>,
    listings: HashMap<PathBuf, Listing>,
    /// The visible rows, rebuilt only when the tree changes.
    rows: Rc<Vec<Row>>,
}

/// Read one directory: directories first, then files, each by name
/// ignoring case.
pub(crate) fn list_dir(dir: &Path) -> Listing {
    let read = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut entries: Vec<Entry> = read
        .filter_map(Result::ok)
        .map(|d| {
            let path = d.path();
            // The entry's own type needs no extra `stat` on most platforms;
            // only a symlink is followed, so a linked directory expands too.
            let is_dir = match d.file_type() {
                Ok(t) if t.is_symlink() => std::fs::metadata(&path).is_ok_and(|m| m.is_dir()),
                Ok(t) => t.is_dir(),
                Err(_) => false,
            };
            Entry {
                name: d.file_name().to_string_lossy().into_owned(),
                path,
                is_dir,
            }
        })
        .collect();
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(entries)
}

impl FolderTree {
    /// A tree for `root`, which should already be canonical.
    pub(crate) fn open(root: PathBuf) -> Self {
        let mut t = Self {
            listings: HashMap::from([(root.clone(), list_dir(&root))]),
            root,
            expanded: BTreeSet::new(),
            rows: Rc::default(),
        };
        t.rebuild();
        t
    }

    #[cfg(test)]
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn name(&self) -> String {
        self.root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.root.display().to_string())
    }

    /// The root's own listing error, if it couldn't be read.
    pub(crate) fn root_error(&self) -> Option<&str> {
        self.listings
            .get(&self.root)?
            .as_ref()
            .err()
            .map(String::as_str)
    }

    pub(crate) fn rows(&self) -> Rc<Vec<Row>> {
        self.rows.clone()
    }

    /// Expand or collapse a directory. Expanding reads it if it hasn't been.
    pub(crate) fn toggle(&mut self, dir: &Path) {
        if !self.expanded.remove(dir) {
            self.expanded.insert(dir.to_path_buf());
            self.listings
                .entry(dir.to_path_buf())
                .or_insert_with(|| list_dir(dir));
        }
        self.rebuild();
    }

    /// The directories a refresh should re-read: the root and every
    /// expanded directory that is still reachable.
    pub(crate) fn watched(&self) -> Vec<PathBuf> {
        let mut dirs = vec![self.root.clone()];
        dirs.extend(
            self.rows
                .iter()
                .filter(|r| r.expanded)
                .map(|r| r.entry.path.clone()),
        );
        dirs
    }

    /// Take fresh listings from a refresh. Returns true if anything visible
    /// changed.
    pub(crate) fn apply(&mut self, fresh: Vec<(PathBuf, Listing)>) -> bool {
        let mut changed = false;
        for (dir, listing) in fresh {
            if self.listings.get(&dir) != Some(&listing) {
                self.listings.insert(dir, listing);
                changed = true;
            }
        }
        if changed {
            self.rebuild();
        }
        changed
    }

    fn rebuild(&mut self) {
        loop {
            let mut rows = vec![];
            self.push_rows(&self.root, 0, &mut rows);
            // An expanded directory shown again (its parent re-expanded, or
            // it reappeared on disk) is read now rather than shown empty.
            let missing: Vec<PathBuf> = rows
                .iter()
                .filter(|r| r.expanded && !self.listings.contains_key(&r.entry.path))
                .map(|r| r.entry.path.clone())
                .collect();
            self.rows = Rc::new(rows);
            if missing.is_empty() {
                break;
            }
            for d in missing {
                let l = list_dir(&d);
                self.listings.insert(d, l);
            }
        }
        // Forget listings nothing shows any more, so the cache can't grow
        // without bound; an expanded directory keeps its state if it comes
        // back.
        let shown: BTreeSet<&Path> = std::iter::once(self.root.as_path())
            .chain(
                self.rows
                    .iter()
                    .filter(|r| r.expanded)
                    .map(|r| r.entry.path.as_path()),
            )
            .collect();
        self.listings.retain(|p, _| shown.contains(p.as_path()));
    }

    fn push_rows(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        let Some(Ok(entries)) = self.listings.get(dir) else {
            return;
        };
        for e in entries {
            let expanded = e.is_dir && self.expanded.contains(&e.path);
            let error = expanded
                .then(|| self.listings.get(&e.path))
                .flatten()
                .and_then(|l| l.as_ref().err().cloned());
            rows.push(Row {
                depth,
                entry: e.clone(),
                expanded,
                error,
            });
            if expanded {
                self.push_rows(&e.path, depth + 1, rows);
            }
        }
    }
}

/// Read each directory (on a background thread, for a refresh).
pub(crate) fn list_all(dirs: Vec<PathBuf>) -> Vec<(PathBuf, Listing)> {
    dirs.into_iter()
        .map(|d| {
            let l = list_dir(&d);
            (d, l)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tree() -> (tempfile::TempDir, FolderTree) {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join("docs/deep")).unwrap();
        fs::create_dir(root.join("Assets")).unwrap();
        fs::write(root.join("b.md"), "").unwrap();
        fs::write(root.join("A.MD"), "").unwrap();
        fs::write(root.join("image.png"), "").unwrap();
        fs::write(root.join("docs/guide.md"), "").unwrap();
        fs::write(root.join("docs/deep/x.md"), "").unwrap();
        (dir, FolderTree::open(root))
    }

    fn names(t: &FolderTree) -> Vec<String> {
        t.rows()
            .iter()
            .map(|r| format!("{}{}", "  ".repeat(r.depth), r.entry.name))
            .collect()
    }

    #[test]
    fn lists_directories_first_then_names_ignoring_case() {
        let (_d, t) = tree();
        assert_eq!(names(&t), ["Assets", "docs", "A.MD", "b.md", "image.png"]);
        let rows = t.rows();
        assert!(rows[2].entry.opens(), "extension case doesn't matter");
        assert!(!rows[4].entry.opens(), "only Markdown opens");
        assert!(!rows[1].entry.opens());
    }

    #[test]
    fn expanding_and_collapsing_directories() {
        let (_d, mut t) = tree();
        let docs = t.root().join("docs");
        t.toggle(&docs);
        t.toggle(&docs.join("deep"));
        assert_eq!(
            names(&t),
            [
                "Assets",
                "docs",
                "  deep",
                "    x.md",
                "  guide.md",
                "A.MD",
                "b.md",
                "image.png"
            ]
        );
        assert_eq!(
            t.watched(),
            [t.root().to_path_buf(), docs.clone(), docs.join("deep")]
        );
        t.toggle(&docs);
        assert_eq!(names(&t), ["Assets", "docs", "A.MD", "b.md", "image.png"]);
        assert_eq!(t.watched(), [t.root().to_path_buf()]);
        // Expanding again remembers the nested directory was open.
        t.toggle(&docs);
        assert_eq!(names(&t).len(), 8);
    }

    #[test]
    fn a_refresh_picks_up_new_and_removed_files() {
        let (_d, mut t) = tree();
        let docs = t.root().join("docs");
        t.toggle(&docs);
        fs::write(docs.join("new.md"), "").unwrap();
        fs::remove_file(t.root().join("b.md")).unwrap();
        assert!(t.apply(list_all(t.watched())));
        assert_eq!(
            names(&t),
            [
                "Assets",
                "docs",
                "  deep",
                "  guide.md",
                "  new.md",
                "A.MD",
                "image.png"
            ]
        );
        assert!(!t.apply(list_all(t.watched())), "nothing changed");
    }

    #[test]
    fn an_expanded_directory_that_vanishes_reports_and_recovers() {
        let (_d, mut t) = tree();
        let assets = t.root().join("Assets");
        t.toggle(&assets);
        fs::remove_dir(&assets).unwrap();
        t.apply(list_all(t.watched()));
        assert!(!names(&t).contains(&"Assets".to_string()));
        fs::create_dir(&assets).unwrap();
        fs::write(assets.join("back.md"), "").unwrap();
        t.apply(list_all(t.watched()));
        assert!(names(&t).contains(&"  back.md".to_string()));
    }

    #[test]
    fn an_unreadable_root_reports_its_error() {
        let dir = tempfile::tempdir().unwrap();
        let t = FolderTree::open(dir.path().join("missing"));
        assert!(t.root_error().is_some());
        assert!(t.rows().is_empty());
    }
}
