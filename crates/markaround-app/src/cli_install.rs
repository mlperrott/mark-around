//! "Install Command-Line Tool…" (macOS app menu, PRD 4.9): put the
//! `markaround` command the bundle carries next to the app on the user's
//! `PATH`, as a symbolic link, so it stays the bundle's own version.
//!
//! The link goes in `/usr/local/bin` when the user may write there, else
//! in `~/.local/bin` (created if need be); the alert says which, and how to
//! put that folder on `PATH` when it may not be. Windows installers put the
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
                "\n\n{} may not be on your PATH: if a new terminal cannot find `markaround`, add \
                 `export PATH=\"{}:$PATH\"` to your shell profile (~/.zshrc).",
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
    if let Some(why) = not_installed(&exe) {
        return Err(why);
    }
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
    install(&tool, &dirs, &shell_path())
}

/// Why a link to the app at `exe` would not last: it runs from a disk
/// image, or from where macOS moved a downloaded app to (App
/// Translocation), not from where the user keeps it.
fn not_installed(exe: &Path) -> Option<String> {
    let s = exe.to_string_lossy();
    (s.starts_with("/Volumes/") || s.contains("/AppTranslocation/")).then(|| {
        "Move MarkAround to your Applications folder and open it from there first: \
         this copy runs from a disk image or a temporary location, and the command \
         would stop working."
            .to_string()
    })
}

/// The folders a terminal's shell has on `PATH`. An app opened from the
/// Finder has a short `PATH` of its own, so the system's list
/// (`/etc/paths`, `/etc/paths.d/*`, which a login shell reads) is added.
fn shell_path() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|v| std::env::split_paths(&v).collect())
        .unwrap_or_default();
    let mut files = vec![PathBuf::from("/etc/paths")];
    if let Ok(entries) = std::fs::read_dir("/etc/paths.d") {
        let mut more: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        more.sort();
        files.extend(more);
    }
    for f in files {
        if let Ok(text) = std::fs::read_to_string(f) {
            dirs.extend(paths_listed(&text));
        }
    }
    dirs
}

/// The folders a `/etc/paths` file lists: one per line, blank lines and
/// `#` comments skipped.
fn paths_listed(text: &str) -> impl Iterator<Item = PathBuf> + '_ {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(PathBuf::from)
}

/// Link `tool` as `markaround` into the first of `dirs` it can be written
/// to: an existing folder the user may write, or the last one, created.
/// An existing link to a MarkAround command is replaced; anything else
/// (another program named markaround) is left alone and the next folder
/// tried. `path` is the shell's `PATH`.
pub(crate) fn install(
    tool: &Path,
    dirs: &[PathBuf],
    path: &[PathBuf],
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
                    on_path: on_path(dir, path),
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

/// Make `at` a symbolic link to `tool`, replacing a link to a MarkAround
/// command already there (this or another copy of the app) in one step.
fn link(tool: &Path, at: &Path) -> io::Result<()> {
    let taken = |why: &str| io::Error::new(io::ErrorKind::AlreadyExists, why.to_string());
    match std::fs::symlink_metadata(at) {
        Ok(m) if m.file_type().is_symlink() => {
            if !is_markaround_tool(&std::fs::read_link(at)?) {
                return Err(taken("a link to another program is already there"));
            }
        }
        Ok(_) => return Err(taken("another file is already there")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    #[cfg(unix)]
    {
        // A new link renamed over the old: `markaround` is never missing.
        let tmp = at.with_file_name(format!(".{TOOL}.{}.tmp", std::process::id()));
        std::fs::remove_file(&tmp).ok();
        std::os::unix::fs::symlink(tool, &tmp)?;
        std::fs::rename(&tmp, at).inspect_err(|_| {
            std::fs::remove_file(&tmp).ok();
        })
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

/// `target` is the command inside a MarkAround app bundle:
/// `….app/Contents/MacOS/markaround`.
fn is_markaround_tool(target: &Path) -> bool {
    let names: Vec<&OsStr> = target.iter().rev().take(4).collect();
    matches!(
        names.as_slice(),
        [tool, macos, contents, app]
            if *tool == TOOL
                && *macos == "MacOS"
                && *contents == "Contents"
                && Path::new(app).extension() == Some(OsStr::new("app"))
    )
}

/// `dir` is one of the folders in `path`.
fn on_path(dir: &Path, path: &[PathBuf]) -> bool {
    let real = dir.canonicalize().ok();
    path.iter()
        .any(|p| p == dir || (real.is_some() && p.canonicalize().ok() == real))
}

#[cfg(all(test, unix))]
mod tests {
    // Not `super::*`: GPUI's own `test` would shadow the built-in one.
    use super::{install, is_markaround_tool, not_installed, paths_listed, TOOL};
    use std::path::{Path, PathBuf};

    #[test]
    fn links_into_the_first_writable_folder_else_creates_the_last() {
        let d = tempfile::tempdir().unwrap();
        let tool = d.path().join("MarkAround.app/Contents/MacOS").join(TOOL);
        std::fs::create_dir_all(tool.parent().unwrap()).unwrap();
        std::fs::write(&tool, "#!/bin/sh\n").unwrap();
        let (system, home_bin) = (
            d.path().join("usr-local-bin"),
            d.path().join("home/.local/bin"),
        );
        let dirs = [system.clone(), home_bin.clone()];

        // No system folder: the home one is made, and is not on PATH.
        let got = install(&tool, &dirs, &[PathBuf::from("/bin")]).unwrap();
        assert_eq!(got.link, home_bin.join(TOOL));
        assert!(!got.on_path);
        assert!(got.message().contains("may not be on your PATH"));
        assert_eq!(std::fs::read_link(&got.link).unwrap(), tool);

        // A writable system folder on PATH wins; a link there to another
        // copy of MarkAround is replaced.
        std::fs::create_dir(&system).unwrap();
        let old = "/Applications/Old/MarkAround.app/Contents/MacOS/markaround";
        std::os::unix::fs::symlink(old, system.join(TOOL)).unwrap();
        let path = [PathBuf::from("/bin"), system.clone()];
        let got = install(&tool, &dirs, &path).unwrap();
        assert_eq!(got.link, system.join(TOOL));
        assert!(got.on_path);
        assert!(!got.message().contains("PATH"));
        assert_eq!(std::fs::read_link(system.join(TOOL)).unwrap(), tool);
        let left: Vec<_> = std::fs::read_dir(&system).unwrap().collect();
        assert_eq!(left.len(), 1, "no temporary link is left behind");

        // A link to another program by that name is left alone.
        std::fs::remove_file(system.join(TOOL)).unwrap();
        std::os::unix::fs::symlink("/opt/other/markaround", system.join(TOOL)).unwrap();
        let got = install(&tool, &dirs, &path).unwrap();
        assert_eq!(got.link, home_bin.join(TOOL));
        assert_eq!(
            std::fs::read_link(system.join(TOOL)).unwrap(),
            Path::new("/opt/other/markaround")
        );

        // So is another file by that name.
        std::fs::remove_file(system.join(TOOL)).unwrap();
        std::fs::write(system.join(TOOL), "someone else's").unwrap();
        let got = install(&tool, &dirs, &[]).unwrap();
        assert_eq!(got.link, home_bin.join(TOOL));
        assert_eq!(std::fs::read(system.join(TOOL)).unwrap(), b"someone else's");
    }

    #[test]
    fn only_a_markaround_bundles_tool_counts_as_ours() {
        assert!(is_markaround_tool(Path::new(
            "/Applications/MarkAround.app/Contents/MacOS/markaround"
        )));
        assert!(is_markaround_tool(Path::new(
            "/Users/me/Apps/MarkAround 2.app/Contents/MacOS/markaround"
        )));
        assert!(!is_markaround_tool(Path::new(
            "/opt/homebrew/bin/markaround"
        )));
        assert!(!is_markaround_tool(Path::new(
            "/Applications/MarkAround.app/Contents/MacOS/MarkAround"
        )));
        assert!(!is_markaround_tool(Path::new("markaround")));
    }

    #[test]
    fn a_disk_image_or_translocated_copy_is_refused() {
        let app = "MarkAround.app/Contents/MacOS/MarkAround";
        let at = |dir: &str| not_installed(&Path::new(dir).join(app));
        assert!(at("/Applications").is_none());
        assert!(at("/Users/me/Applications").is_none());
        assert!(at("/Volumes/MarkAround")
            .unwrap()
            .contains("Applications folder"));
        assert!(at("/private/var/folders/x/T/AppTranslocation/ABCD/d").is_some());
    }

    #[test]
    fn etc_paths_lists_folders_one_per_line() {
        let got: Vec<PathBuf> =
            paths_listed("/usr/local/bin\n\n# comment\n  /usr/bin  \n").collect();
        assert_eq!(
            got,
            [PathBuf::from("/usr/local/bin"), PathBuf::from("/usr/bin")]
        );
    }
}
