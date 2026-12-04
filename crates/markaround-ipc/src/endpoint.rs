//! Where the app listens (PRD 4.9 "Transport and security"): a per-user
//! socket in a directory only the user can open, or on Windows a named pipe
//! named for the user. `MARKAROUND_SOCKET` names another one, so
//! development and test runs leave the user's running app alone.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

/// The environment variable that overrides the socket path (on Windows,
/// the pipe name).
pub const SOCKET_ENV: &str = "MARKAROUND_SOCKET";

/// A socket's path including its terminating NUL must fit `sun_path`:
/// 104 bytes on macOS and the BSDs, 108 on Linux. The smaller limit is
/// used everywhere.
#[cfg(unix)]
const SUN_PATH: usize = 104;

/// The socket's file name inside its directory.
#[cfg(unix)]
const SOCKET_NAME: &str = "markaround.sock";

/// The local socket the app listens on and the CLI connects to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// The socket file, or on Windows the pipe's full name
    /// (`\\.\pipe\...`).
    pub path: PathBuf,
    /// The directory was chosen by us and must be made, or checked to be,
    /// the user's alone (Unix). `false` for `MARKAROUND_SOCKET`, whose
    /// directory is the caller's business.
    pub private_dir: bool,
}

impl Endpoint {
    /// The user's endpoint: `MARKAROUND_SOCKET` if set, else the
    /// platform's per-user default.
    pub fn from_env() -> io::Result<Self> {
        let env = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty());
        if let Some(p) = env(SOCKET_ENV) {
            return Ok(Self::named(p));
        }
        Self::default_for(&env)
    }

    /// An endpoint at an explicit path (on Windows, a pipe name, given with
    /// or without its `\\.\pipe\` prefix).
    pub fn named(p: impl Into<OsString>) -> Self {
        let p: OsString = p.into();
        #[cfg(windows)]
        let p = {
            let s = p.to_string_lossy();
            if s.starts_with(r"\\.\pipe\") {
                p
            } else {
                OsString::from(format!(r"\\.\pipe\{s}"))
            }
        };
        Self {
            path: PathBuf::from(p),
            private_dir: false,
        }
    }

    /// The platform default, given the environment.
    #[cfg(unix)]
    pub fn default_for(env: &dyn Fn(&str) -> Option<OsString>) -> io::Result<Self> {
        // SAFETY: getuid cannot fail and has no preconditions.
        let uid = unsafe { libc::getuid() };
        Ok(Self {
            path: unix_socket_path(env, uid, cfg!(target_os = "macos")),
            private_dir: true,
        })
    }

    #[cfg(windows)]
    pub fn default_for(_env: &dyn Fn(&str) -> Option<OsString>) -> io::Result<Self> {
        let sid = crate::windows::user_sid()?;
        Ok(Self {
            path: PathBuf::from(format!(r"\\.\pipe\markaround-{sid}")),
            private_dir: false,
        })
    }

    /// The lock taken while checking for a running app and replacing a
    /// socket left behind by a crash (Unix).
    #[cfg(unix)]
    pub(crate) fn lock_path(&self) -> PathBuf {
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(".lock");
        self.path.with_file_name(name)
    }
}

/// The socket path on Unix, from the environment and the user's id.
///
/// - Linux and the BSDs: `$XDG_RUNTIME_DIR/markaround/` (the runtime
///   directory is the user's alone, per the XDG spec).
/// - macOS: `$TMPDIR/markaround-<uid>/` (`TMPDIR` is per-user there).
/// - Otherwise, or when that path is too long for `sun_path`:
///   `/tmp/markaround-<uid>/`.
#[cfg(unix)]
pub fn unix_socket_path(env: &dyn Fn(&str) -> Option<OsString>, uid: u32, macos: bool) -> PathBuf {
    let absolute = |k: &str| env(k).map(PathBuf::from).filter(|p| p.is_absolute());
    let per_user = format!("markaround-{uid}");
    let dir = if macos {
        absolute("TMPDIR").map(|t| t.join(&per_user))
    } else {
        absolute("XDG_RUNTIME_DIR").map(|r| r.join("markaround"))
    };
    let fits = |p: &PathBuf| p.as_os_str().len() < SUN_PATH;
    dir.map(|d| d.join(SOCKET_NAME))
        .filter(fits)
        .unwrap_or_else(|| PathBuf::from("/tmp").join(per_user).join(SOCKET_NAME))
}

/// Make `dir` the user's alone: create it 0700, or check an existing one
/// is a real directory (not a link) owned by the user, and take group and
/// other access away. Refuses a directory another user owns.
#[cfg(unix)]
pub(crate) fn secure_dir(dir: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    // Opened without following a link, and checked and fixed through the
    // open handle (fstat, fchmod): the directory cannot be swapped for
    // another between the check and the fix.
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(dir);
    let not_ours = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is not a directory owned by this user: Agents cannot connect",
                dir.display()
            ),
        )
    };
    let handle = match handle {
        Ok(h) => h,
        // A link (ELOOP) or not a directory (ENOTDIR).
        Err(e) if matches!(e.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
            return Err(not_ours())
        }
        Err(e) => return Err(e),
    };
    let meta = handle.metadata()?;
    // SAFETY: getuid cannot fail and has no preconditions.
    let uid = unsafe { libc::getuid() };
    if !meta.file_type().is_dir() || meta.uid() != uid {
        return Err(not_ours());
    }
    if meta.mode() & 0o077 != 0 {
        handle.set_permissions(std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let m: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), OsString::from(v)))
            .collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn linux_uses_the_runtime_dir_else_tmp() {
        let env = env_of(&[("XDG_RUNTIME_DIR", "/run/user/1000")]);
        assert_eq!(
            unix_socket_path(&env, 1000, false),
            PathBuf::from("/run/user/1000/markaround/markaround.sock")
        );
        let env = env_of(&[]);
        assert_eq!(
            unix_socket_path(&env, 1000, false),
            PathBuf::from("/tmp/markaround-1000/markaround.sock")
        );
        // A relative runtime directory is ignored, as the XDG spec says.
        let env = env_of(&[("XDG_RUNTIME_DIR", "run")]);
        assert_eq!(
            unix_socket_path(&env, 7, false),
            PathBuf::from("/tmp/markaround-7/markaround.sock")
        );
    }

    #[test]
    fn macos_uses_its_per_user_tmpdir_unless_too_long() {
        let t = "/var/folders/zz/zyxvpxvq6csfxvn_n0000000000000/T/";
        let env = env_of(&[("TMPDIR", t)]);
        let p = unix_socket_path(&env, 501, true);
        assert_eq!(
            p,
            PathBuf::from(t)
                .join("markaround-501")
                .join("markaround.sock")
        );
        assert!(p.as_os_str().len() < SUN_PATH);
        let long = format!("/{}", "x".repeat(90));
        let env = env_of(&[("TMPDIR", &long)]);
        assert_eq!(
            unix_socket_path(&env, 501, true),
            PathBuf::from("/tmp/markaround-501/markaround.sock")
        );
    }

    #[test]
    fn an_explicit_socket_is_used_as_it_is() {
        let e = Endpoint::named("/tmp/x/test.sock");
        assert_eq!(e.path, PathBuf::from("/tmp/x/test.sock"));
        assert!(!e.private_dir);
        assert_eq!(e.lock_path(), PathBuf::from("/tmp/x/test.sock.lock"));
    }

    #[test]
    fn the_socket_directory_is_made_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("sock");
        secure_dir(&dir).unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        // An existing one left open to others is closed.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        secure_dir(&dir).unwrap();
        assert_eq!(mode(&dir), 0o700);
        // A link in its place is refused.
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(secure_dir(&link).is_err());
        // And a link to a directory open to others is not "fixed" through.
        let open = d.path().join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o755)).unwrap();
        let to_open = d.path().join("to-open");
        std::os::unix::fs::symlink(&open, &to_open).unwrap();
        assert!(secure_dir(&to_open).is_err());
        assert_eq!(mode(&open), 0o755);
        // A file in its place is refused.
        let file = d.path().join("file");
        std::fs::write(&file, "").unwrap();
        assert!(secure_dir(&file).is_err());
    }
}
