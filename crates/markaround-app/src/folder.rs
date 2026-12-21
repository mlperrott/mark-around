//! A Folder's file tree (PRD 4.2), without any UI.
//!
//! `FolderTree` is in memory only: it never touches the disk. Directories
//! are read by `read_dirs` on a background thread and handed in with
//! `apply`. Only the root and the directories the user has expanded are
//! read, and a refresh re-reads one only when its modification time moved,
//! so a Folder of thousands of files costs only what is on screen. The tree
//! shows every file; only Markdown files open in the editor.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use markaround_search::index::is_markdown;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub name: String,
    /// The path as reached through the Folder (what opens).
    pub path: PathBuf,
    /// The canonical path (symlinks resolved), to match open Documents.
    pub key: PathBuf,
    pub is_dir: bool,
}

impl Entry {
    /// Only Markdown files open in the editor.
    pub(crate) fn opens(&self) -> bool {
        !self.is_dir && is_markdown(&self.path)
    }
}

/// A directory's entries, or why it couldn't be read.
pub(crate) type Listing = Result<Vec<Entry>, String>;

/// A directory as last read: its modification time and entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Read {
    pub modified: Option<SystemTime>,
    pub listing: Listing,
}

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
    reads: HashMap<PathBuf, Read>,
    /// The visible rows, rebuilt only when the tree changes.
    rows: Rc<Vec<Row>>,
    /// Bumped by every `toggle`, so a read started before one can't
    /// overwrite what it showed.
    generation: u64,
}

/// A directory to read, with the modification time it had when last read
/// (`None`: read it whatever it says).
pub(crate) type ReadRequest = (PathBuf, Option<SystemTime>);

/// Never the user's own files: what Git keeps (a directory, or a file in
/// a worktree) and the Finder's notes. Other names that start with a dot
/// are shown.
fn hidden(name: &std::ffi::OsStr) -> bool {
    name == ".git" || name == ".DS_Store"
}

/// Read one directory: directories first, then files, each by name
/// ignoring case. Blocking: call it off the UI thread.
pub(crate) fn read_dir(dir: &Path) -> Read {
    let modified = std::fs::metadata(dir).and_then(|m| m.modified()).ok();
    let listing = (|| {
        let base = std::fs::canonicalize(dir).map_err(|e| e.to_string())?;
        let read = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
        let mut entries: Vec<Entry> = read
            .filter_map(Result::ok)
            .filter(|d| !hidden(&d.file_name()))
            .map(|d| {
                let path = d.path();
                let name = d.file_name();
                // The entry's own type needs no extra `stat` on most
                // platforms; only a symlink is followed and resolved.
                let (is_dir, key) = match d.file_type() {
                    Ok(t) if t.is_symlink() => (
                        std::fs::metadata(&path).is_ok_and(|m| m.is_dir()),
                        std::fs::canonicalize(&path).unwrap_or_else(|_| base.join(&name)),
                    ),
                    Ok(t) => (t.is_dir(), base.join(&name)),
                    Err(_) => (false, base.join(&name)),
                };
                Entry {
                    name: name.to_string_lossy().into_owned(),
                    path,
                    key,
                    is_dir,
                }
            })
            .collect();
        // One lowercase copy per entry, not two per comparison; the path
        // breaks ties between names that only differ in invalid UTF-8.
        entries.sort_by_cached_key(|e| {
            (
                !e.is_dir,
                e.name.to_lowercase(),
                e.name.clone(),
                e.path.clone(),
            )
        });
        Ok(entries)
    })();
    Read { modified, listing }
}

/// How recently a directory must have changed for its modification time
/// not to be trusted: a change within the same clock tick as our read
/// would leave the time unmoved.
const SETTLE: Duration = Duration::from_secs(2);

/// Read each requested directory whose modification time moved (on a
/// background thread). Unchanged ones are left out.
pub(crate) fn read_dirs(requests: Vec<ReadRequest>) -> Vec<(PathBuf, Read)> {
    read_dirs_at(requests, SystemTime::now())
}

fn read_dirs_at(requests: Vec<ReadRequest>, now: SystemTime) -> Vec<(PathBuf, Read)> {
    requests
        .into_iter()
        .filter_map(|(dir, last)| {
            if let Some(last) = last {
                let now_mod = std::fs::metadata(&dir).and_then(|m| m.modified()).ok();
                let settled = now.duration_since(last).is_ok_and(|age| age > SETTLE);
                if now_mod == Some(last) && settled {
                    return None;
                }
            }
            let r = read_dir(&dir);
            Some((dir, r))
        })
        .collect()
}

impl FolderTree {
    /// A tree for `root`, which should already be canonical. Nothing is
    /// read yet: `missing` asks for the root.
    pub(crate) fn new(root: PathBuf) -> Self {
        Self {
            root,
            expanded: BTreeSet::new(),
            reads: HashMap::new(),
            rows: Rc::default(),
            generation: 0,
        }
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn name(&self) -> String {
        self.root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.root.display().to_string())
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// The root's own error, if it couldn't be read.
    pub(crate) fn root_error(&self) -> Option<&str> {
        self.reads
            .get(&self.root)?
            .listing
            .as_ref()
            .err()
            .map(String::as_str)
    }

    /// The root was read and holds nothing at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.reads
            .get(&self.root)
            .is_some_and(|r| r.listing.as_ref().is_ok_and(|l| l.is_empty()))
    }

    pub(crate) fn rows(&self) -> Rc<Vec<Row>> {
        self.rows.clone()
    }

    /// Expand or collapse a directory. A newly shown directory is read by
    /// the caller, via `missing`.
    pub(crate) fn toggle(&mut self, dir: &Path) {
        if !self.expanded.remove(dir) {
            self.expanded.insert(dir.to_path_buf());
        }
        self.generation += 1;
        self.rebuild();
    }

    fn shown_dirs(&self) -> impl Iterator<Item = &Path> {
        std::iter::once(self.root.as_path()).chain(
            self.rows
                .iter()
                .filter(|r| r.expanded)
                .map(|r| r.entry.path.as_path()),
        )
    }

    /// Shown directories that have never been read: read them now.
    pub(crate) fn missing(&self) -> Vec<ReadRequest> {
        self.shown_dirs()
            .filter(|d| !self.reads.contains_key(*d))
            .map(|d| (d.to_path_buf(), None))
            .collect()
    }

    /// Every shown directory, for a refresh.
    pub(crate) fn watched(&self) -> Vec<ReadRequest> {
        self.shown_dirs()
            .map(|d| (d.to_path_buf(), self.reads.get(d).and_then(|r| r.modified)))
            .collect()
    }

    /// Take fresh reads started at `generation`. Reads of directories no
    /// longer shown, or from before a `toggle`, are dropped. Returns true if
    /// anything visible changed.
    pub(crate) fn apply(&mut self, generation: u64, fresh: Vec<(PathBuf, Read)>) -> bool {
        if generation != self.generation {
            return false;
        }
        let mut changed = false;
        for (dir, read) in fresh {
            let shown = dir == self.root || self.expanded.contains(&dir);
            if shown && self.reads.get(&dir) != Some(&read) {
                self.reads.insert(dir, read);
                changed = true;
            }
        }
        if changed {
            self.rebuild();
        }
        changed
    }

    fn rebuild(&mut self) {
        let mut rows = vec![];
        self.push_rows(&self.root, 0, &mut rows);
        self.rows = Rc::new(rows);
        // Forget reads nothing shows any more, so the cache can't grow
        // without bound. Expanded state is kept, so a directory shown again
        // opens as it was.
        let shown: BTreeSet<PathBuf> = self.shown_dirs().map(Path::to_path_buf).collect();
        self.reads.retain(|p, _| shown.contains(p));
    }

    fn push_rows(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        let Some(Read {
            listing: Ok(entries),
            ..
        }) = self.reads.get(dir)
        else {
            return;
        };
        for e in entries {
            let expanded = e.is_dir && self.expanded.contains(&e.path);
            let error = expanded
                .then(|| self.reads.get(&e.path))
                .flatten()
                .and_then(|r| r.listing.as_ref().err().cloned());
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Read what the tree is missing until it is complete, as the
    /// Workspace does in the background.
    fn load(t: &mut FolderTree) {
        loop {
            let m = t.missing();
            if m.is_empty() {
                return;
            }
            let g = t.generation();
            t.apply(g, read_dirs(m));
        }
    }

    fn refresh(t: &mut FolderTree) -> bool {
        let g = t.generation();
        let changed = t.apply(g, read_dirs(t.watched()));
        load(t);
        changed
    }

    fn toggle(t: &mut FolderTree, dir: &Path) {
        t.toggle(dir);
        load(t);
    }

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
        let mut t = FolderTree::new(root);
        load(&mut t);
        (dir, t)
    }

    fn names(t: &FolderTree) -> Vec<String> {
        t.rows()
            .iter()
            .map(|r| format!("{}{}", "  ".repeat(r.depth), r.entry.name))
            .collect()
    }

    #[test]
    fn a_new_tree_reads_nothing_until_asked() {
        let t = FolderTree::new(PathBuf::from("/nowhere"));
        assert!(t.rows().is_empty());
        assert_eq!(t.missing(), [(PathBuf::from("/nowhere"), None)]);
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
    fn git_and_finder_files_are_left_out() {
        let d = tempfile::tempdir().unwrap();
        for dir in [".git", ".github", "sub"] {
            std::fs::create_dir(d.path().join(dir)).unwrap();
        }
        std::fs::write(d.path().join("sub/.git"), "gitdir: x\n").unwrap();
        for f in [".DS_Store", ".gitignore", "a.md"] {
            std::fs::write(d.path().join(f), "x\n").unwrap();
        }
        let listed = |dir: &Path| -> Vec<String> {
            let read = read_dir(dir).listing.unwrap();
            read.into_iter().map(|e| e.name).collect()
        };
        assert_eq!(listed(d.path()), [".github", "sub", ".gitignore", "a.md"]);
        assert!(listed(&d.path().join("sub")).is_empty());
    }

    #[test]
    fn every_markdown_extension_opens_from_the_tree() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        for f in ["a.markdown", "b.mdown", "c.MKD", "d.mdx"] {
            fs::write(root.join(f), "").unwrap();
        }
        let mut t = FolderTree::new(root);
        load(&mut t);
        let opens: Vec<(String, bool)> = t
            .rows()
            .iter()
            .map(|r| (r.entry.name.clone(), r.entry.opens()))
            .collect();
        assert_eq!(
            opens,
            [
                ("a.markdown".into(), true),
                ("b.mdown".into(), true),
                ("c.MKD".into(), true),
                ("d.mdx".into(), false),
            ]
        );
    }

    #[test]
    fn expanding_and_collapsing_directories() {
        let (_d, mut t) = tree();
        let root = t.root().to_path_buf();
        let docs = root.join("docs");
        toggle(&mut t, &docs);
        toggle(&mut t, &docs.join("deep"));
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
        let watched: Vec<PathBuf> = t.watched().into_iter().map(|(p, _)| p).collect();
        assert_eq!(watched, [root.clone(), docs.clone(), docs.join("deep")]);
        toggle(&mut t, &docs);
        assert_eq!(names(&t), ["Assets", "docs", "A.MD", "b.md", "image.png"]);
        assert_eq!(t.watched().len(), 1);
        // Expanding again remembers the nested directory was open.
        toggle(&mut t, &docs);
        assert_eq!(names(&t).len(), 8);
    }

    #[test]
    fn a_refresh_picks_up_new_and_removed_files() {
        let (_d, mut t) = tree();
        let docs = t.root().join("docs");
        toggle(&mut t, &docs);
        fs::write(docs.join("new.md"), "").unwrap();
        fs::remove_file(t.root().join("b.md")).unwrap();
        assert!(refresh(&mut t));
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
        assert!(!refresh(&mut t), "nothing changed");
    }

    #[test]
    fn settled_unchanged_directories_are_not_reread() {
        let (_d, t) = tree();
        let root = t.root().to_path_buf();
        let m = fs::metadata(&root).unwrap().modified().unwrap();
        let later = m + Duration::from_secs(60);
        assert_eq!(read_dirs_at(vec![(root.clone(), Some(m))], later).len(), 0);
        // A recent modification time is never trusted.
        assert_eq!(read_dirs_at(vec![(root.clone(), Some(m))], m).len(), 1);
        // Nor is one that doesn't match.
        let other = m - Duration::from_secs(5);
        assert_eq!(read_dirs_at(vec![(root, Some(other))], later).len(), 1);
    }

    #[test]
    fn an_expanded_directory_that_vanishes_reports_and_recovers() {
        let (_d, mut t) = tree();
        let assets = t.root().join("Assets");
        toggle(&mut t, &assets);
        fs::remove_dir(&assets).unwrap();
        refresh(&mut t);
        assert!(!names(&t).contains(&"Assets".to_string()));
        fs::create_dir(&assets).unwrap();
        fs::write(assets.join("back.md"), "").unwrap();
        refresh(&mut t);
        assert!(names(&t).contains(&"  back.md".to_string()));
    }

    #[test]
    fn reads_from_before_a_toggle_or_of_hidden_dirs_are_dropped() {
        let (_d, mut t) = tree();
        let docs = t.root().join("docs");
        toggle(&mut t, &docs);
        let g = t.generation();
        let stale = read_dirs(t.watched().into_iter().map(|(p, _)| (p, None)).collect());
        toggle(&mut t, &docs); // collapsed while the read was in flight
        assert!(!t.apply(g, stale.clone()));
        // Same generation, but docs is no longer shown: not re-added.
        let g = t.generation();
        assert!(!t.apply(g, stale.into_iter().filter(|(p, _)| *p == docs).collect()));
        assert_eq!(t.watched().len(), 1);
    }

    #[test]
    fn an_unreadable_root_reports_its_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = FolderTree::new(dir.path().join("missing"));
        load(&mut t);
        assert!(t.root_error().is_some());
        assert!(t.rows().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_entry_is_keyed_by_its_target() {
        let (_d, t) = tree();
        let root = t.root().to_path_buf();
        std::os::unix::fs::symlink(root.join("b.md"), root.join("link.md")).unwrap();
        let r = read_dir(&root);
        let link = r
            .listing
            .unwrap()
            .into_iter()
            .find(|e| e.name == "link.md")
            .unwrap();
        assert_eq!(link.key, root.join("b.md"));
        assert_eq!(link.path, root.join("link.md"));
    }
}
