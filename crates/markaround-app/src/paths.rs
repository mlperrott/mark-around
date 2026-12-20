//! Where MarkAround keeps its own files, and how it replaces one whole.
//!
//! An environment variable that is empty counts as unset. Tests never
//! reach the user's real directories: each caller gives them its own.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The directory `key` names, if it is set.
fn env(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The user's home directory joined with `rel`.
fn home(rel: &str) -> Option<PathBuf> {
    env("HOME").map(|h| h.join(rel))
}

/// `dir` for a person to read, with `~` for the user's home directory.
pub(crate) fn tilde(dir: &Path) -> String {
    let rest = env("HOME").and_then(|h| dir.strip_prefix(h).ok().map(Path::to_path_buf));
    match rest {
        Some(r) if r.as_os_str().is_empty() => "~".into(),
        Some(r) => Path::new("~").join(r).display().to_string(),
        None => dir.display().to_string(),
    }
}

/// The per-user config directory, for settings: `%APPDATA%\MarkAround` on
/// Windows, `~/Library/Application Support/MarkAround` on macOS, else
/// `$XDG_CONFIG_HOME/markaround` (or `~/.config/markaround`). None when
/// none of these is known: settings are then not saved.
pub(crate) fn config_dir() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        env("APPDATA").map(|d| d.join("MarkAround"))
    } else if cfg!(target_os = "macos") {
        home("Library/Application Support/MarkAround")
    } else {
        env("XDG_CONFIG_HOME")
            .or_else(|| home(".config"))
            .map(|d| d.join("markaround"))
    }
}

/// The state directory, for the journal and the remote image answers:
/// `markaround` in `%LOCALAPPDATA%` on Windows, in `~/Library/Application
/// Support` on macOS, else in `$XDG_STATE_HOME` (or `~/.local/state`). In
/// the temporary directory, which the OS may clear, only when none of
/// these is known.
pub(crate) fn state_dir() -> PathBuf {
    let base = if cfg!(target_os = "windows") {
        env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        home("Library/Application Support")
    } else {
        env("XDG_STATE_HOME").or_else(|| home(".local/state"))
    };
    base.unwrap_or_else(std::env::temp_dir).join("markaround")
}

/// The cache directory, for what can be fetched or made again:
/// `markaround` in `%LOCALAPPDATA%` on Windows, in `~/Library/Caches` on
/// macOS, else in `$XDG_CACHE_HOME` (or `~/.cache`); in the temporary
/// directory when none of these is known.
pub(crate) fn cache_dir() -> PathBuf {
    let base = if cfg!(target_os = "windows") {
        env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        home("Library/Caches")
    } else {
        env("XDG_CACHE_HOME").or_else(|| home(".cache"))
    };
    base.unwrap_or_else(std::env::temp_dir).join("markaround")
}

/// Whether a write waits until the disk has the bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Durability {
    /// Synced before it replaces the old file, so a power cut leaves the
    /// old or the new one, never an empty one.
    Synced,
    /// Not waited for: for files that can be made again.
    Cached,
}

/// Write `bytes` to `path` whole, making its directory if needed: to a
/// temporary file of this write's own, then renamed over it, so a crash
/// never leaves half a file and two writes at once never share one. The
/// temporary file is removed if anything fails.
///
/// Only for MarkAround's own files: saving a Document also keeps its
/// permissions and links.
pub(crate) fn write_whole(path: &Path, bytes: &[u8], durability: Durability) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let tmp = tmp_path(path);
    let written = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        if durability == Durability::Synced {
            f.sync_all()?;
        }
        // Closed first: Windows may refuse to rename an open file.
        drop(f);
        fs::rename(&tmp, path)
    })();
    if written.is_err() {
        // Best effort: the write's own error is the one to report.
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// A temporary file next to `path`, unique to this process and write. It
/// ends in `.tmp`, so it is never taken for a file of `path`'s kind.
fn tmp_path(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.{n}.tmp", std::process::id()));
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    use super::{tmp_path, write_whole, Durability};
    use std::fs;
    use std::path::Path;

    #[test]
    fn temporary_files_are_unique_and_end_in_tmp() {
        let p = Path::new("/x/0123.img");
        let (a, b) = (tmp_path(p), tmp_path(p));
        assert_ne!(a, b);
        assert_eq!(a.parent(), p.parent());
        assert_eq!(a.extension().unwrap(), "tmp");
    }

    #[test]
    fn a_write_replaces_the_file_and_leaves_nothing_else() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("new/dir/f.txt");
        for durability in [Durability::Synced, Durability::Cached] {
            write_whole(&p, b"old and longer", durability).unwrap();
            write_whole(&p, b"new", durability).unwrap();
            assert_eq!(fs::read(&p).unwrap(), b"new");
        }
        assert_eq!(fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_failed_write_leaves_no_temporary_file() {
        let d = tempfile::tempdir().unwrap();
        // A directory that holds something can't be renamed over.
        let p = d.path().join("f.txt");
        fs::create_dir(&p).unwrap();
        fs::write(p.join("kept"), "").unwrap();
        assert!(write_whole(&p, b"x", Durability::Synced).is_err());
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
        assert!(p.join("kept").exists());
    }
}
