//! The on-disk image cache (PRD 4.3): the bytes of remote images, and
//! downsampled copies of large local ones, under the user's cache
//! directory, kept under a size cap by evicting the least recently used.
//!
//! An entry is one file named by a hash of its key, holding the key
//! itself (so a hash collision reads as a miss) then the bytes. Reading
//! an entry touches its modification time, which is what "recently used"
//! means when evicting. Everything here is best effort: a cache that
//! cannot be read or written just misses.

use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

/// The default cap: 200 MB.
pub(crate) const DISK_CAP: u64 = 200 * 1024 * 1024;

/// Where the cache lives: `$XDG_CACHE_HOME/markaround/images` (else
/// `~/.cache`) on Linux, `~/Library/Caches` on macOS, `%LOCALAPPDATA%` on
/// Windows.
pub(crate) fn default_dir() -> PathBuf {
    if cfg!(test) {
        return std::env::temp_dir().join(format!("markaround-test-cache-{}", std::process::id()));
    }
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = if cfg!(target_os = "windows") {
        env("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Caches"))
    } else {
        env("XDG_CACHE_HOME").or_else(|| env("HOME").map(|h| h.join(".cache")))
    };
    base.unwrap_or_else(std::env::temp_dir)
        .join("markaround")
        .join("images")
}

#[derive(Debug)]
pub(crate) struct DiskCache {
    dir: PathBuf,
    cap: u64,
}

impl DiskCache {
    pub(crate) fn new(dir: PathBuf, cap: u64) -> Self {
        Self { dir, cap }
    }

    fn file(&self, key: &str) -> PathBuf {
        let h = markaround_text::journal::content_hash(key.as_bytes());
        self.dir.join(format!("{h:016x}.img"))
    }

    /// The bytes stored for `key`, marking them used.
    pub(crate) fn get(&self, key: &str) -> Option<Vec<u8>> {
        let path = self.file(key);
        let mut f = fs::File::open(&path).ok()?;
        let mut len = [0u8; 4];
        f.read_exact(&mut len).ok()?;
        let len = u32::from_le_bytes(len) as usize;
        if len != key.len() {
            return None;
        }
        let mut stored = vec![0; len];
        f.read_exact(&mut stored).ok()?;
        if stored != key.as_bytes() {
            return None;
        }
        let mut bytes = vec![];
        f.read_to_end(&mut bytes).ok()?;
        drop(f);
        touch(&path);
        Some(bytes)
    }

    /// Store `bytes` for `key`, then evict down to the cap.
    pub(crate) fn put(&self, key: &str, bytes: &[u8]) -> io::Result<()> {
        let size = 4 + key.len() as u64 + bytes.len() as u64;
        if size > self.cap {
            return Ok(());
        }
        fs::create_dir_all(&self.dir)?;
        let path = self.file(key);
        let mut data = Vec::with_capacity(size as usize);
        data.extend_from_slice(&(key.len() as u32).to_le_bytes());
        data.extend_from_slice(key.as_bytes());
        data.extend_from_slice(bytes);
        // Written aside, then moved in: a reader never sees half an entry.
        // The name is this write's own: two threads may store one key.
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("tmp.{}.{n}", std::process::id()));
        if let Err(e) = fs::write(&tmp, &data).and_then(|()| fs::rename(&tmp, &path)) {
            // Best effort: what is left is only a stray temporary file.
            fs::remove_file(&tmp).ok();
            return Err(e);
        }
        self.evict(&path);
        Ok(())
    }

    /// Delete the least recently used entries until the rest fit the cap;
    /// `keep` (the entry just written) goes last.
    fn evict(&self, keep: &Path) {
        let Ok(dir) = fs::read_dir(&self.dir) else {
            return;
        };
        let mut entries: Vec<(SystemTime, u64, PathBuf)> = dir
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "img"))
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                Some((m.modified().ok()?, m.len(), e.path()))
            })
            .collect();
        let mut used: u64 = entries.iter().map(|e| e.1).sum();
        if used <= self.cap {
            return;
        }
        entries.sort_by_key(|e| (e.2 == keep, e.0));
        for (_, len, path) in entries {
            if used <= self.cap {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                used -= len;
            }
        }
    }
}

fn touch(path: &Path) {
    // Best effort: an entry not touched is only evicted sooner.
    if let Ok(f) = fs::File::options().write(true).open(path) {
        f.set_modified(SystemTime::now()).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn entries_round_trip_and_miss_on_another_key() {
        let dir = tempfile::tempdir().unwrap();
        let c = DiskCache::new(dir.path().join("images"), 1 << 20);
        assert_eq!(c.get("a"), None);
        c.put("a", b"bytes of a").unwrap();
        assert_eq!(c.get("a").as_deref(), Some(&b"bytes of a"[..]));
        // Another key in a's file reads as a miss.
        let a = c.file("a");
        fs::rename(&a, c.file("b")).unwrap();
        assert_eq!(c.get("b"), None);
    }

    #[test]
    fn concurrent_writes_of_one_key_and_failed_ones_leave_no_temporary_files() {
        let dir = tempfile::tempdir().unwrap();
        let c = std::sync::Arc::new(DiskCache::new(dir.path().to_path_buf(), 1 << 20));
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let c = c.clone();
                std::thread::spawn(move || {
                    for _ in 0..20 {
                        let r = c.put("same", &[i; 1000]);
                        // With a shared temporary name, one write's rename
                        // finds its file moved by another's. (Windows may
                        // refuse a rename over a file being replaced.)
                        if cfg!(unix) {
                            r.unwrap();
                        }
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let got = c.get("same").unwrap();
        assert!(
            got.len() == 1000 && got.iter().all(|b| *b == got[0]),
            "one whole entry"
        );
        // A directory where the entry goes: the rename fails.
        fs::remove_file(c.file("other")).ok();
        fs::create_dir(c.file("other")).unwrap();
        fs::write(c.file("other").join("x"), "").unwrap();
        assert!(c.put("other", b"bytes").is_err());
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.iter().all(|n| n.ends_with(".img")), "{names:?}");
    }

    #[test]
    fn the_least_recently_used_go_first() {
        let dir = tempfile::tempdir().unwrap();
        let c = DiskCache::new(dir.path().to_path_buf(), 1000);
        let blob = vec![7u8; 300];
        let pause = || std::thread::sleep(Duration::from_millis(20));
        c.put("one", &blob).unwrap();
        pause();
        c.put("two", &blob).unwrap();
        pause();
        c.put("three", &blob).unwrap();
        pause();
        // Reading "one" makes "two" the least recently used.
        assert!(c.get("one").is_some());
        pause();
        c.put("four", &blob).unwrap();
        assert!(c.get("two").is_none(), "evicted");
        for k in ["one", "three", "four"] {
            assert!(c.get(k).is_some(), "{k} kept");
        }
        let total: u64 = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.metadata().unwrap().len())
            .sum();
        assert!(total <= 1000);
        // An entry larger than the whole cache is not kept.
        c.put("huge", &vec![0u8; 2000]).unwrap();
        assert!(c.get("huge").is_none());
        assert!(c.get("four").is_some());
    }
}
