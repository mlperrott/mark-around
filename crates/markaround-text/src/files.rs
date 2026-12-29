//! Replacing a Document's file whole (ADR-0002), and files only the user
//! may read.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The most names tried for a temporary file.
const MAX_NAMES: usize = 100;
/// The most bytes of a file's name in its temporary file's: most file
/// systems take 255 in all.
const MAX_STEM: usize = 100;

/// Make `dir`, and what is missing above it, for the user alone (Unix;
/// elsewhere it inherits who may read it). One made before, by a version
/// that left it open to others, is closed to them.
pub(crate) fn private_dir(dir: &Path) -> io::Result<()> {
    if dir.as_os_str().is_empty() {
        return Ok(()); // The current one, not made here.
    }
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
        b.mode(0o700).create(dir)?;
        let mode = fs::metadata(dir)?.permissions().mode();
        if mode & 0o077 != 0 {
            // Best effort: the files in it are private all the same.
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(mode & 0o700));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    b.create(dir)
}

/// Whether the file `path`, which is there, refuses to be written: its
/// permissions, a lock on it or a read-only file system.
pub fn refuses_writes(path: &Path) -> bool {
    // Asked, not opened to write: closing it again would tell whoever
    // watches the file that it was written.
    #[cfg(unix)]
    let writable = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()))
        .map_err(io::Error::from)
        .and_then(|p| {
            // SAFETY: `p` ends in a NUL.
            // As who would open it (`AT_EACCESS`).
            let asked = unsafe {
                libc::faccessat(libc::AT_FDCWD, p.as_ptr(), libc::W_OK, libc::AT_EACCESS)
            };
            match asked {
                0 => Ok(()),
                _ => Err(io::Error::last_os_error()),
            }
        });
    #[cfg(not(unix))]
    let writable = File::options().write(true).open(path).map(drop);
    writable.is_err_and(|e| {
        matches!(
            e.kind(),
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
        )
    })
}

/// Create the file `path`, which must not exist (not as a link either): for
/// the user alone if `private` (Unix).
pub(crate) fn create_new(path: &Path, private: bool) -> io::Result<File> {
    let mut o = File::options();
    o.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    o.open(path)
}

/// A temporary file beside `target`, removed when dropped unless kept.
struct Temp {
    path: PathBuf,
    keep: bool,
}

impl Temp {
    fn beside(target: &Path, private: bool) -> io::Result<(Self, File)> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let stem = target.file_name().unwrap_or_default().to_string_lossy();
        let (stem, _) = stem.split_at(stem.floor_char_boundary(MAX_STEM));
        for _ in 0..MAX_NAMES {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("{stem}.mdsave.{}.{n}.tmp", std::process::id());
            let path = target.with_file_name(name);
            match create_new(&path, private) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                made => return made.map(|f| (Self { path, keep: false }, f)),
            }
        }
        Err(io::Error::other("no name free for a temporary file"))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        if !self.keep {
            // Best effort: after a rename it is gone.
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Make `bytes` the contents of the file `target`, created if there is
/// none, so that a crash leaves the old text or the new, and wait until the
/// disk has them. Returns what the file is then.
///
/// The bytes go to a temporary file, renamed over `target` once it has the
/// owner, permissions, access list and extended attributes `target` has.
/// Where one can't be kept that way, or the file has another name (a hard
/// link), it is written in place instead, and the temporary file, whole and
/// synced, stays until that is done. On Windows only the bytes are kept so
/// far: the file takes its folder's access list, and leaves its other names
/// with the old text.
pub fn replace(target: &Path, bytes: &[u8]) -> io::Result<fs::Metadata> {
    let old = match fs::metadata(target) {
        Ok(m) => Some(m),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    // Private until it is known who may read `target`.
    let (mut tmp, mut f) = Temp::beside(target, old.is_some())?;
    f.write_all(bytes)?;
    let keeps = match &old {
        Some(old) if old.is_file() => {
            !has_other_names(old) && attributes::keep(target, old, &f).is_ok()
        }
        _ => true,
    };
    if !keeps {
        close_to_others(&f);
        f.sync_all()?;
        drop(f);
        // If it can't be opened it is as it was, and the temporary file goes.
        let over = File::options().write(true).open(target)?;
        sync_dir(target);
        return write_over(over, bytes).map_err(|e| {
            tmp.keep = true;
            io::Error::new(
                e.kind(),
                format!("{e}; the text is kept in {}", tmp.path.display()),
            )
        });
    }
    f.sync_all()?;
    // Taken before the rename: a later write by someone else then always
    // looks different.
    let now = f.metadata()?;
    // Closed first: Windows may refuse to rename an open file.
    drop(f);
    fs::rename(&tmp.path, target)?;
    sync_dir(target);
    Ok(now)
}

/// Make `bytes` all there is in the open file `f`.
fn write_over(mut f: File, bytes: &[u8]) -> io::Result<fs::Metadata> {
    f.write_all(bytes)?;
    f.set_len(bytes.len() as u64)?;
    f.sync_all()?;
    f.metadata()
}

/// Let only the user read `f`, which may have some of the permissions of the
/// file it was to replace, but not all. Best effort.
fn close_to_others(f: &File) {
    #[cfg(unix)]
    let _ = f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600));
    #[cfg(not(unix))]
    let _ = f;
}

/// Wait until the disk has the names in `file`'s directory: a rename is
/// otherwise not certain to outlast a power cut. Best effort: some file
/// systems can't, and the file's bytes are written all the same.
fn sync_dir(file: &Path) {
    #[cfg(unix)]
    {
        let dir = file.parent().filter(|d| !d.as_os_str().is_empty());
        let _ = File::open(dir.unwrap_or(Path::new("."))).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    let _ = file;
}

#[cfg(unix)]
fn has_other_names(m: &fs::Metadata) -> bool {
    std::os::unix::fs::MetadataExt::nlink(m) > 1
}

#[cfg(not(unix))]
fn has_other_names(_: &fs::Metadata) -> bool {
    false
}

#[cfg(not(unix))]
mod attributes {
    use super::*;

    pub(super) fn keep(_: &Path, _: &fs::Metadata, _: &File) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(unix)]
mod attributes {
    use super::*;
    use std::os::unix::fs::{fchown, MetadataExt as _, PermissionsExt as _};

    /// Give `new` the owner, permissions, access list and extended
    /// attributes of the file `old`, which `m` is of.
    pub(super) fn keep(old: &Path, m: &fs::Metadata, new: &File) -> io::Result<()> {
        let made = new.metadata()?;
        if (made.uid(), made.gid()) != (m.uid(), m.gid()) {
            fchown(new, Some(m.uid()), Some(m.gid()))?;
        }
        // Before the mode, which alone may let in someone the access list
        // keeps out.
        extended(&File::open(old)?, new)?;
        // After the owner, a change of which may clear some.
        let mode = m.mode() & 0o7777;
        if new.metadata()?.mode() & 0o7777 != mode {
            new.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn extended(old: &File, new: &File) -> io::Result<()> {
        use std::os::fd::AsRawFd as _;
        for what in [libc::COPYFILE_ACL, libc::COPYFILE_XATTR] {
            // SAFETY: both descriptors are open for the call, and a null
            // state is allowed.
            let done = unsafe {
                libc::fcopyfile(old.as_raw_fd(), new.as_raw_fd(), std::ptr::null_mut(), what)
            };
            if done < 0 {
                let e = io::Error::last_os_error();
                // Else a file system without them: there is nothing to keep.
                if e.raw_os_error() != Some(libc::ENOTSUP) {
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn extended(old: &File, new: &File) -> io::Result<()> {
        let names = xattr::names(old)?;
        for name in &names {
            let value = xattr::get(old, name)?;
            // The system may have given it the same (a security label).
            if xattr::get(new, name).ok().as_ref() != Some(&value) {
                xattr::set(new, name, &value)?;
            }
        }
        for name in xattr::names(new)? {
            // An access list from the directory; labels are the system's.
            if !names.contains(&name) && !name.as_bytes().starts_with(b"security.") {
                xattr::remove(new, &name)?;
            }
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    fn extended(_: &File, _: &File) -> io::Result<()> {
        Ok(())
    }

    /// Extended attributes; an access list is one of them.
    #[cfg(target_os = "linux")]
    pub(super) mod xattr {
        use std::ffi::{CStr, CString};
        use std::fs::File;
        use std::io;
        use std::os::fd::AsRawFd as _;

        /// What `call` puts in a buffer, given it and its length; given
        /// none, it says how long that is.
        fn read(call: impl Fn(*mut u8, usize) -> isize) -> io::Result<Vec<u8>> {
            loop {
                let size = usize::try_from(call(std::ptr::null_mut(), 0))
                    .map_err(|_| io::Error::last_os_error())?;
                let mut buf = vec![0; size];
                if size == 0 {
                    return Ok(buf);
                }
                match usize::try_from(call(buf.as_mut_ptr(), size)) {
                    Ok(n) => {
                        buf.truncate(n);
                        return Ok(buf);
                    }
                    Err(_) => {
                        let e = io::Error::last_os_error();
                        // It grew meanwhile.
                        if e.raw_os_error() != Some(libc::ERANGE) {
                            return Err(e);
                        }
                    }
                }
            }
        }

        fn check(done: i32) -> io::Result<()> {
            if done < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }

        pub(in crate::files) fn names(f: &File) -> io::Result<Vec<CString>> {
            // SAFETY: `read` gives a buffer of the length it says, or none.
            let list = read(|buf, len| unsafe { libc::flistxattr(f.as_raw_fd(), buf.cast(), len) });
            match list {
                Ok(list) => Ok(list
                    .split_inclusive(|&b| b == 0)
                    .filter_map(|n| CStr::from_bytes_with_nul(n).ok().map(CStr::to_owned))
                    .collect()),
                // A file system without them.
                Err(e) if matches!(e.raw_os_error(), Some(libc::ENOTSUP | libc::ENOSYS)) => {
                    Ok(vec![])
                }
                Err(e) => Err(e),
            }
        }

        pub(in crate::files) fn get(f: &File, name: &CStr) -> io::Result<Vec<u8>> {
            // SAFETY: as in `names`; `name` ends in a NUL.
            read(|buf, len| unsafe {
                libc::fgetxattr(f.as_raw_fd(), name.as_ptr(), buf.cast(), len)
            })
        }

        pub(in crate::files) fn set(f: &File, name: &CStr, value: &[u8]) -> io::Result<()> {
            // SAFETY: `name` ends in a NUL, and `value` is as long as said.
            check(unsafe {
                libc::fsetxattr(
                    f.as_raw_fd(),
                    name.as_ptr(),
                    value.as_ptr().cast(),
                    value.len(),
                    0,
                )
            })
        }

        pub(in crate::files) fn remove(f: &File, name: &CStr) -> io::Result<()> {
            // SAFETY: `name` ends in a NUL.
            check(unsafe { libc::fremovexattr(f.as_raw_fd(), name.as_ptr()) })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut n: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        n.sort();
        n
    }

    #[test]
    fn a_file_is_created_and_replaced_and_nothing_is_left() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.md");
        for text in ["long old text", "new", ""] {
            let m = replace(&p, text.as_bytes()).unwrap();
            assert_eq!(fs::read(&p).unwrap(), text.as_bytes());
            assert_eq!(m.len(), text.len() as u64);
            assert_eq!(
                m.modified().unwrap(),
                fs::metadata(&p).unwrap().modified().unwrap()
            );
        }
        assert_eq!(names(d.path()), ["a.md"]);
    }

    #[test]
    fn a_failed_write_leaves_no_temporary_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("dir");
        fs::create_dir(&p).unwrap();
        fs::write(p.join("kept"), "").unwrap();
        assert!(replace(&p, b"x").is_err());
        assert_eq!(names(d.path()), ["dir"]);
        assert_eq!(names(&p), ["kept"]);
    }

    /// Neon: the temporary file's name was longer than the file's, and one
    /// near the limit could not be saved.
    #[test]
    fn a_file_with_a_long_name_is_replaced() {
        let d = tempfile::tempdir().unwrap();
        for name in ["é".repeat(120) + ".md", "a".repeat(252) + ".md"] {
            let p = d.path().join(&name);
            // Counted in other units, or not taken at all, elsewhere.
            if fs::write(&p, "old").is_err() {
                continue;
            }
            replace(&p, b"new").unwrap();
            assert_eq!(fs::read(&p).unwrap(), b"new");
        }
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

        fn mode(p: &Path) -> u32 {
            fs::metadata(p).unwrap().mode() & 0o777
        }

        #[test]
        fn permissions_are_kept() {
            let d = tempfile::tempdir().unwrap();
            let p = d.path().join("a.md");
            fs::write(&p, "old").unwrap();
            for m in [0o600, 0o640, 0o666, 0o755] {
                fs::set_permissions(&p, fs::Permissions::from_mode(m)).unwrap();
                replace(&p, b"new").unwrap();
                assert_eq!(mode(&p), m);
            }
            // A new file is as any program makes it, not private.
            let (new, plain) = (d.path().join("new.md"), d.path().join("plain"));
            replace(&new, b"x").unwrap();
            fs::write(&plain, "x").unwrap();
            assert_eq!(mode(&new), mode(&plain));
        }

        /// The temporary file never shows a private Document to others.
        #[test]
        fn a_temporary_file_starts_private() {
            let d = tempfile::tempdir().unwrap();
            let (tmp, _f) = Temp::beside(&d.path().join("a.md"), true).unwrap();
            assert_eq!(mode(&tmp.path), 0o600);
        }

        /// Neon: the mode was given before the access list, and one that
        /// could not be given left the text open to others.
        #[test]
        fn a_temporary_file_is_opened_to_others_last() {
            let d = tempfile::tempdir().unwrap();
            let p = d.path().join("a.md");
            fs::write(&p, "old").unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
            let m = fs::metadata(&p).unwrap();
            let (tmp, f) = Temp::beside(&p, true).unwrap();
            fs::remove_file(&p).unwrap();
            assert!(attributes::keep(&p, &m, &f).is_err());
            assert_eq!(mode(&tmp.path), 0o600);
        }

        /// Neon: a file that can't be written over is as it was, so no
        /// second copy of the text is left beside it.
        #[test]
        fn a_file_not_written_over_leaves_no_copy() {
            let d = tempfile::tempdir().unwrap();
            let (p, other) = (d.path().join("a.md"), d.path().join("b.md"));
            fs::write(&p, "old").unwrap();
            fs::hard_link(&p, &other).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o400)).unwrap();
            // Root may write it all the same.
            if refuses_writes(&p) {
                assert!(replace(&p, b"new").is_err());
                assert_eq!(fs::read(&p).unwrap(), b"old");
            }
            assert_eq!(names(d.path()), ["a.md", "b.md"]);
        }

        #[test]
        fn another_name_of_the_file_shows_the_new_text() {
            let d = tempfile::tempdir().unwrap();
            let (p, other) = (d.path().join("a.md"), d.path().join("b.md"));
            fs::write(&p, "the old text").unwrap();
            fs::hard_link(&p, &other).unwrap();
            let m = replace(&p, b"new").unwrap();
            assert_eq!(fs::read(&p).unwrap(), b"new");
            assert_eq!(fs::read(&other).unwrap(), b"new");
            assert_eq!((m.nlink(), m.len()), (2, 3));
            assert_eq!(names(d.path()), ["a.md", "b.md"]);
        }

        /// Skipped where the temporary directory's file system has none.
        #[cfg(target_os = "linux")]
        #[test]
        fn extended_attributes_are_kept() {
            use super::super::attributes::xattr;
            let d = tempfile::tempdir().unwrap();
            let p = d.path().join("a.md");
            fs::write(&p, "old").unwrap();
            let (one, two) = (c"user.one", c"user.two");
            let f = File::open(&p).unwrap();
            if xattr::set(&f, one, b"1").is_err() {
                return;
            }
            xattr::set(&f, two, b"").unwrap();
            let was = fs::metadata(&p).unwrap().ino();
            replace(&p, b"new").unwrap();
            // Replaced, not written in place.
            assert_ne!(fs::metadata(&p).unwrap().ino(), was);
            let f = File::open(&p).unwrap();
            assert_eq!(xattr::get(&f, one).unwrap(), b"1");
            assert_eq!(xattr::get(&f, two).unwrap(), b"");
        }

        /// A file MarkAround only looks at is not reported as written to
        /// whoever watches it.
        #[cfg(target_os = "linux")]
        #[test]
        fn asking_whether_a_file_can_be_written_touches_nothing() {
            use std::os::fd::{AsRawFd as _, FromRawFd as _};
            let d = tempfile::tempdir().unwrap();
            let p = d.path().join("a.md");
            fs::write(&p, "x").unwrap();
            let name = std::ffi::CString::new(p.to_str().unwrap()).unwrap();
            // SAFETY: the descriptor is new and owned by `events` alone, and
            // `name` ends in a NUL.
            let mut events = unsafe {
                let fd = libc::inotify_init1(libc::IN_NONBLOCK);
                assert!(fd >= 0);
                let events = File::from_raw_fd(fd);
                assert!(
                    libc::inotify_add_watch(events.as_raw_fd(), name.as_ptr(), libc::IN_ALL_EVENTS)
                        >= 0
                );
                events
            };
            assert!(!refuses_writes(&p));
            let got = io::Read::read(&mut events, &mut [0; 256]).unwrap_err();
            assert_eq!(got.kind(), io::ErrorKind::WouldBlock);
            // Root may write it all the same.
            fs::set_permissions(&p, fs::Permissions::from_mode(0o400)).unwrap();
            assert_eq!(
                refuses_writes(&p),
                File::options().write(true).open(&p).is_err()
            );
        }

        #[test]
        fn a_directory_left_open_to_others_is_closed() {
            let d = tempfile::tempdir().unwrap();
            let dir = d.path().join("x/journal");
            private_dir(&dir).unwrap();
            assert_eq!((mode(&dir), mode(&d.path().join("x"))), (0o700, 0o700));
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o775)).unwrap();
            private_dir(&dir).unwrap();
            assert_eq!(mode(&dir), 0o700);
            private_dir(Path::new("")).unwrap();
        }
    }
}
