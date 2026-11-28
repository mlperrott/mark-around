//! A Folder's files as one flat list, for the Quick Switcher (and, next,
//! full-text search).
//!
//! The Folder tree reads only the directories on screen; searching needs
//! every file. `walk` reads the whole Folder once, on a background thread,
//! and the caller keeps the result and re-walks only when the search opens
//! again, never per keystroke. Like `git`, it leaves out what `.gitignore`
//! (and `.ignore`) files ignore and the `.git` directory itself, so a
//! `node_modules` or `target` does not drown the Folder's own files; hidden
//! files are kept, as the tree shows them. Symlinked directories are not
//! followed (no cycles); symlinked files are listed.

use std::path::{Path, PathBuf};

/// The most files indexed: past this the index is marked `truncated`.
pub const MAX_FILES: usize = 200_000;

/// One file in the Folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedFile {
    /// The path relative to the Folder, `/`-separated on every platform.
    pub rel: String,
    /// The path as reached through the Folder (what opens).
    pub path: PathBuf,
    /// Only Markdown files open in the editor.
    pub opens: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderIndex {
    /// Sorted by `rel`.
    pub files: Vec<IndexedFile>,
    /// The Folder had more than the limit; the rest are left out.
    pub truncated: bool,
}

pub fn is_markdown(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

/// Every file under `root`, up to `limit` of them. Blocking: call it off the
/// UI thread. Unreadable directories are skipped.
pub fn walk(root: &Path, limit: usize) -> FolderIndex {
    let mut files = vec![];
    let mut truncated = false;
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .follow_links(false)
        // A Folder need not be a Git repository for its .gitignore to count.
        .require_git(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build();
    for entry in walker.filter_map(Result::ok) {
        // A symlink to a file counts; one to a directory is not followed.
        let is_file = match entry.file_type() {
            Some(t) if t.is_symlink() => entry.path().is_file(),
            Some(t) => t.is_file(),
            None => false,
        };
        if !is_file {
            continue;
        }
        if files.len() == limit {
            truncated = true;
            break;
        }
        let path = entry.into_path();
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        files.push(IndexedFile {
            opens: is_markdown(&path),
            rel,
            path,
        });
    }
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    FolderIndex { files, truncated }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tree(files: &[&str]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for f in files {
            let p = d.path().join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "x").unwrap();
        }
        d
    }

    fn rels(i: &FolderIndex) -> Vec<&str> {
        i.files.iter().map(|f| f.rel.as_str()).collect()
    }

    #[test]
    fn lists_every_file_relative_and_sorted() {
        let d = tree(&["b.md", "a/c.txt", "a/deep/d.MD", ".hidden.md"]);
        let i = walk(d.path(), MAX_FILES);
        assert_eq!(rels(&i), [".hidden.md", "a/c.txt", "a/deep/d.MD", "b.md"]);
        let opens: Vec<bool> = i.files.iter().map(|f| f.opens).collect();
        assert_eq!(opens, [true, false, true, true]);
        assert_eq!(i.files[2].path, d.path().join("a/deep/d.MD"));
        assert!(!i.truncated);
    }

    #[test]
    fn leaves_out_what_git_ignores_and_git_itself() {
        let d = tree(&[
            "keep.md",
            "node_modules/pkg/readme.md",
            ".git/HEAD",
            "notes/scratch.md",
        ]);
        fs::write(d.path().join(".gitignore"), "node_modules/\nscratch.md\n").unwrap();
        let i = walk(d.path(), MAX_FILES);
        assert_eq!(rels(&i), [".gitignore", "keep.md"]);
    }

    #[test]
    fn stops_at_the_limit() {
        let d = tree(&["a.md", "b.md", "c.md"]);
        let i = walk(d.path(), 2);
        assert_eq!(i.files.len(), 2);
        assert!(i.truncated);
    }

    #[cfg(unix)]
    #[test]
    fn follows_file_links_but_not_directory_links() {
        let d = tree(&["real/a.md"]);
        std::os::unix::fs::symlink(d.path().join("real"), d.path().join("loop")).unwrap();
        std::os::unix::fs::symlink(d.path().join("real/a.md"), d.path().join("link.md")).unwrap();
        let i = walk(d.path(), MAX_FILES);
        assert_eq!(rels(&i), ["link.md", "real/a.md"]);
    }
}
