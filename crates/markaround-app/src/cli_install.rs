//! "Install Command-Line Tool…" (macOS app menu, PRD 4.9): put the
//! `markaround` command the bundle carries next to the app on the user's
//! `PATH`, as a symbolic link, so it stays the bundle's own version.
//!
//! The link goes in `/usr/local/bin` when the user may write there, else
//! in `~/.local/bin` (created if need be); the alert says which, and how to
//! put that folder on `PATH` when it is not. Windows installers put the
//! tool on `PATH` themselves.

use gpui_kit::*;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

actions!(markaround, [InstallCommandLineTool]);

/// The tool's file name.
const TOOL: &str = "markaround";

pub(crate) fn init(cx: &mut App) {
    cx.on_action(|_: &InstallCommandLineTool, cx| {
        let (title, detail) = match install_here() {
            Ok(done) => ("Command-line tool installed", done.message()),
            Err(e) => ("The command-line tool was not installed", e),
        };
        crate::workspace::alert_anywhere(title, detail, cx);
    });
}

/// Where the tool was linked, and whether that folder is on `PATH`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Installed {
    pub(crate) link: PathBuf,
    pub(crate) on_path: bool,
}

impl Installed {
    fn message(&self) -> String {
        let dir = self.link.parent().unwrap_or(Path::new("/"));
        let mut m = format!(
            "{} now runs MarkAround's markaround command, for coding agents and the terminal. \
             Run `markaround skill install` to teach your agents to use it.",
            self.link.display()
        );
        if !self.on_path {
            m.push_str(&format!(
                "\n\n{} is not on your PATH yet: add `export PATH=\"{}:$PATH\"` to your shell profile \
                 (~/.zshrc), then open a new terminal.",
                dir.display(),
                dir.display()
            ));
        }
        m
    }
}

/// Link the tool beside this app into the first folder that takes it.
fn install_here() -> Result<Installed, String> {
    let exe = std::env::current_exe()
        .and_then(|e| e.canonicalize())
        .map_err(|e| format!("Cannot find MarkAround's own location: {e}"))?;
    let tool = exe.with_file_name(TOOL);
    if !tool.is_file() {
        return Err(format!(
            "This copy of MarkAround has no command-line tool at {}.",
            tool.display()
        ));
    }
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .ok_or("Cannot find your home folder (HOME is not set).")?;
    let dirs = [
        PathBuf::from("/usr/local/bin"),
        Path::new(&home).join(".local").join("bin"),
    ];
    install(&tool, &dirs, std::env::var_os("PATH").as_deref())
}

/// Link `tool` as `markaround` into the first of `dirs` it can be written
/// to: an existing folder the user may write, or the last one, created.
/// An existing link there is replaced; anything else (another program
/// named markaround) is left alone and the next folder tried.
pub(crate) fn install(
    tool: &Path,
    dirs: &[PathBuf],
    path_var: Option<&OsStr>,
) -> Result<Installed, String> {
    let mut why = vec![];
    for (i, dir) in dirs.iter().enumerate() {
        let last = i + 1 == dirs.len();
        if last {
            if let Err(e) = std::fs::create_dir_all(dir) {
                why.push(format!("{}: {e}", dir.display()));
                continue;
            }
        } else if !dir.is_dir() {
            continue;
        }
        match link(tool, &dir.join(TOOL)) {
            Ok(()) => {
                let link = dir.join(TOOL);
                return Ok(Installed {
                    on_path: on_path(dir, path_var),
                    link,
                });
            }
            Err(e) => why.push(format!("{}: {e}", dir.join(TOOL).display())),
        }
    }
    Err(format!(
        "Could not link it into any folder. {}",
        why.join("; ")
    ))
}

/// Make `at` a symbolic link to `tool`, replacing a link already there.
fn link(tool: &Path, at: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(at) {
        Ok(m) if m.file_type().is_symlink() => std::fs::remove_file(at)?,
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "another file is already there",
            ))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(tool, at)
    }
    #[cfg(not(unix))]
    {
        let _ = tool;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the installer puts the tool on PATH on this system",
        ))
    }
}

/// `dir` is one of the folders in `path_var`.
fn on_path(dir: &Path, path_var: Option<&OsStr>) -> bool {
    let same = |p: &Path| {
        p == dir || matches!((p.canonicalize(), dir.canonicalize()), (Ok(a), Ok(b)) if a == b)
    };
    path_var.is_some_and(|v| std::env::split_paths(v).any(|p| same(&p)))
}

#[cfg(all(test, unix))]
mod tests {
    // Not `super::*`: GPUI's own `test` would shadow the built-in one.
    use super::{install, TOOL};
    use std::ffi::OsStr;
    use std::path::Path;

    #[test]
    fn links_into_the_first_writable_folder_else_creates_the_last() {
        let d = tempfile::tempdir().unwrap();
        let tool = d.path().join("bundle").join(TOOL);
        std::fs::create_dir_all(tool.parent().unwrap()).unwrap();
        std::fs::write(&tool, "#!/bin/sh\n").unwrap();
        let (system, home_bin) = (
            d.path().join("usr-local-bin"),
            d.path().join("home/.local/bin"),
        );

        // No system folder: the home one is made, and is not on PATH.
        let got = install(
            &tool,
            &[system.clone(), home_bin.clone()],
            Some(OsStr::new("/bin")),
        )
        .unwrap();
        assert_eq!(got.link, home_bin.join(TOOL));
        assert!(!got.on_path);
        assert!(got.message().contains("is not on your PATH"));
        assert_eq!(std::fs::read_link(&got.link).unwrap(), tool);

        // A writable system folder on PATH wins; a link there is replaced.
        std::fs::create_dir(&system).unwrap();
        std::os::unix::fs::symlink("/old/markaround", system.join(TOOL)).unwrap();
        let path = std::env::join_paths([Path::new("/bin"), &system]).unwrap();
        let got = install(&tool, &[system.clone(), home_bin.clone()], Some(&path)).unwrap();
        assert_eq!(got.link, system.join(TOOL));
        assert!(got.on_path);
        assert!(!got.message().contains("PATH yet"));
        assert_eq!(std::fs::read_link(system.join(TOOL)).unwrap(), tool);

        // Another program by that name is left alone.
        std::fs::remove_file(system.join(TOOL)).unwrap();
        std::fs::write(system.join(TOOL), "someone else's").unwrap();
        let got = install(&tool, &[system.clone(), home_bin.clone()], None).unwrap();
        assert_eq!(got.link, home_bin.join(TOOL));
        assert_eq!(std::fs::read(system.join(TOOL)).unwrap(), b"someone else's");
    }
}
