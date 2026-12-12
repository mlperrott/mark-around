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
use std::sync::atomic::{AtomicBool, Ordering};

/// The most files indexed, and the most Markdown files: past either the
/// index is marked `truncated`.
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

/// How the Folder is walked, for the index and for full-text search
/// alike: `.gitignore` and `.ignore` files count, `.git` does not, hidden
/// files are kept and directory links are not followed.
pub(crate) fn walker(root: &Path) -> ignore::WalkBuilder {
    let mut b = ignore::WalkBuilder::new(root);
    b.hidden(false)
        .follow_links(false)
        // A Folder need not be a Git repository for its .gitignore to count;
        // but then ignore files above it (a stray one in a home directory)
        // must not, so only the Folder's own are read.
        .require_git(false)
        .parents(false)
        // Never applied to the root itself, so a Folder named .git is read.
        .filter_entry(|e| e.file_name() != ".git");
    b
}

/// A file, or a link to one; a link to a directory is not followed.
pub(crate) fn is_file(entry: &ignore::DirEntry) -> bool {
    match entry.file_type() {
        Some(t) if t.is_symlink() => entry.path().is_file(),
        Some(t) => t.is_file(),
        None => false,
    }
}

/// A path relative to the Folder, `/`-separated on every platform.
pub(crate) fn rel_string(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// The extensions of a Markdown file, the set the macOS installer registers
/// (the Windows installers register `.md` and `.markdown` only).
pub const MARKDOWN_EXTENSIONS: [&str; 4] = ["md", "markdown", "mdown", "mkd"];

/// Whether `p` names a Markdown file: its extension is one of
/// [`MARKDOWN_EXTENSIONS`], in any case. The one test wherever MarkAround
/// picks Documents for the user: the Folder tree, the Quick Switcher, Folder
/// search, drops and links. A file the user opens by name (Open File, the
/// OS, `markaround open`) opens whatever its extension.
///
/// A path ending in a separator or a `.` component (`dir.md/`, `dir.md/.`)
/// names a directory, though `Path::extension` reads past both.
pub fn is_markdown(p: &Path) -> bool {
    let b = p.as_os_str().as_encoded_bytes();
    let sep = |c: u8| std::path::is_separator(char::from(c));
    let dir = match b {
        [.., c] if sep(*c) => true,
        [.., c, b'.'] if sep(*c) => true,
        _ => false,
    };
    !dir && p.extension().is_some_and(|e| {
        MARKDOWN_EXTENSIONS
            .iter()
            .any(|m| e.eq_ignore_ascii_case(m))
    })
}

/// Every file under `root`: up to `limit` files in all, past which only
/// Markdown files are still listed, up to `limit` of those, so a Folder
/// crowded with other files still finds every Document. Blocking: call it
/// off the UI thread. Unreadable directories are skipped. `None` if
/// `cancel` was set meanwhile (the Folder or window closed).
pub fn walk(root: &Path, limit: usize, cancel: &AtomicBool) -> Option<FolderIndex> {
    let mut files = vec![];
    let mut markdown = 0;
    let mut truncated = false;
    for entry in walker(root).build().filter_map(Result::ok) {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        if !is_file(&entry) {
            continue;
        }
        let opens = is_markdown(entry.path());
        if !opens && files.len() >= limit {
            truncated = true;
            continue;
        }
        if opens && markdown == limit {
            truncated = true;
            break;
        }
        let path = entry.into_path();
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let rel = rel_string(rel);
        markdown += usize::from(opens);
        files.push(IndexedFile { opens, rel, path });
    }
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    Some(FolderIndex { files, truncated })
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

    fn go(root: &Path, limit: usize) -> FolderIndex {
        walk(root, limit, &AtomicBool::new(false)).unwrap()
    }

    fn rels(i: &FolderIndex) -> Vec<&str> {
        i.files.iter().map(|f| f.rel.as_str()).collect()
    }

    #[test]
    fn lists_every_file_relative_and_sorted() {
        let d = tree(&["b.md", "a/c.txt", "a/deep/d.MD", ".hidden.md"]);
        let i = go(d.path(), MAX_FILES);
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
        let i = go(d.path(), MAX_FILES);
        assert_eq!(rels(&i), [".gitignore", "keep.md"]);
    }

    #[test]
    fn markdown_means_four_extensions_in_any_case() {
        for p in [
            "a.md",
            "a.markdown",
            "a.mdown",
            "a.mkd",
            "A.MD",
            "dir/b.MarkDown",
            "c.MDOWN",
            "d.Mkd",
        ] {
            assert!(is_markdown(Path::new(p)), "{p}");
        }
        for p in [
            "a.mdx", "a.txt", "md", "markdown", "a.md.bak", "a.", ".md", "dir.md/x", "dir.md/",
            "dir.md/.",
        ] {
            assert!(!is_markdown(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn every_markdown_extension_opens() {
        let d = tree(&["a.md", "b.markdown", "c.MDOWN", "d.mkd", "e.mdx", "f.txt"]);
        let i = go(d.path(), MAX_FILES);
        let opens: Vec<&str> = i
            .files
            .iter()
            .filter(|f| f.opens)
            .map(|f| f.rel.as_str())
            .collect();
        assert_eq!(opens, ["a.md", "b.markdown", "c.MDOWN", "d.mkd"]);
    }

    #[test]
    fn stops_at_the_limit() {
        let d = tree(&["a.md", "b.md", "c.md"]);
        let i = go(d.path(), 2);
        assert_eq!(i.files.len(), 2);
        assert!(i.truncated);
    }

    #[test]
    fn markdown_files_are_listed_past_the_limit_of_other_files() {
        let d = tree(&["a.txt", "b.txt", "c.txt", "d.md", "e/f.md"]);
        let i = go(d.path(), 2);
        assert!(i.truncated);
        let md: Vec<&str> = i
            .files
            .iter()
            .filter(|f| f.opens)
            .map(|f| f.rel.as_str())
            .collect();
        assert_eq!(md, ["d.md", "e/f.md"]);
        assert!(i.files.iter().filter(|f| !f.opens).count() <= 2);
    }

    #[test]
    fn a_cancelled_walk_gives_nothing() {
        let d = tree(&["a.md"]);
        assert_eq!(walk(d.path(), MAX_FILES, &AtomicBool::new(true)), None);
    }

    #[test]
    fn a_folder_named_git_is_listed() {
        let d = tree(&[".git/a.md", ".git/sub/.git/HEAD"]);
        let i = go(&d.path().join(".git"), MAX_FILES);
        assert_eq!(rels(&i), ["a.md"]);
    }

    /// Ignore files above the Folder do not count: outside a repository a
    /// stray one (say in the home directory) would hide the Folder's files.
    #[test]
    fn ignore_files_above_the_folder_do_not_count() {
        let d = tree(&["folder/a.md", "folder/b.txt"]);
        fs::write(d.path().join(".gitignore"), "*.md\n").unwrap();
        fs::write(d.path().join("folder/.gitignore"), "*.txt\n").unwrap();
        let i = go(&d.path().join("folder"), MAX_FILES);
        assert_eq!(rels(&i), [".gitignore", "a.md"]);
    }

    #[cfg(unix)]
    #[test]
    fn follows_file_links_but_not_directory_links() {
        let d = tree(&["real/a.md"]);
        std::os::unix::fs::symlink(d.path().join("real"), d.path().join("loop")).unwrap();
        std::os::unix::fs::symlink(d.path().join("real/a.md"), d.path().join("link.md")).unwrap();
        let i = go(d.path(), MAX_FILES);
        assert_eq!(rels(&i), ["link.md", "real/a.md"]);
    }
}
