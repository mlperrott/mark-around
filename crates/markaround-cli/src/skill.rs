//! `markaround skill`: the Agent Skill bundled with this CLI version
//! (PRD 4.9), put where the user's coding harnesses look for skills.
//!
//! - `~/.claude/skills/markaround` when `~/.claude` exists (Claude Code);
//! - `~/.agents/skills/markaround` when another harness's folder exists
//!   (`~/.codex`, `~/.gemini`, `~/.cursor`), or when none is found.
//!
//! `--target claude|agents` forces one location; `--project` writes under
//! the working directory instead of the home folder.

use std::io;
use std::path::{Path, PathBuf};

/// The skill, as this CLI version describes itself.
pub(crate) const SKILL_MD: &str = include_str!("../skill/SKILL.md");

/// The skill's folder name, under each `skills` folder.
const NAME: &str = "markaround";

/// Folders of harnesses that read `~/.agents/skills`.
const AGENTS_HARNESSES: [&str; 3] = [".codex", ".gemini", ".cursor"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    /// `.claude/skills`
    Claude,
    /// `.agents/skills`
    Agents,
}

impl Target {
    pub(crate) fn parse(s: &str) -> Option<Self> {
        match s {
            "claude" => Some(Target::Claude),
            "agents" => Some(Target::Agents),
            _ => None,
        }
    }

    fn folder(self) -> &'static str {
        match self {
            Target::Claude => ".claude",
            Target::Agents => ".agents",
        }
    }
}

/// Where the skill goes: forced by `target`, else by which harness
/// folders `home` holds.
pub(crate) fn targets(home: &Path, target: Option<Target>) -> Vec<Target> {
    if let Some(t) = target {
        return vec![t];
    }
    let mut out = vec![];
    if home.join(".claude").is_dir() {
        out.push(Target::Claude);
    }
    let others = AGENTS_HARNESSES.iter().any(|h| home.join(h).is_dir());
    if others || out.is_empty() {
        out.push(Target::Agents);
    }
    out
}

/// The skill's folder for each target, under `base` (the home folder, or
/// the project with `--project`).
pub(crate) fn dirs(base: &Path, targets: &[Target]) -> Vec<PathBuf> {
    targets
        .iter()
        .map(|t| base.join(t.folder()).join("skills").join(NAME))
        .collect()
}

/// Where installing or uninstalling stopped: the files done before it,
/// the path that failed, and why.
#[derive(Debug)]
pub(crate) struct Stopped {
    pub(crate) done: Vec<PathBuf>,
    pub(crate) path: PathBuf,
    pub(crate) error: String,
}

/// Write `SKILL.md` into each of `dirs`, creating them. The files written.
/// The skill folder and its `SKILL.md` must be a real folder and file: a
/// symbolic link (a dotfile manager's) is refused, never written through.
/// Folders above them may be links.
pub(crate) fn install(dirs: &[PathBuf]) -> Result<Vec<PathBuf>, Stopped> {
    let mut done = vec![];
    for d in dirs {
        match install_one(d) {
            Ok(f) => done.push(f),
            Err((path, error)) => return Err(Stopped { done, path, error }),
        }
    }
    Ok(done)
}

/// An error at `p`, as `install_one` reports it.
fn at(p: &Path) -> impl FnOnce(io::Error) -> (PathBuf, String) + '_ {
    move |e| (p.to_path_buf(), e.to_string())
}

fn install_one(d: &Path) -> Result<PathBuf, (PathBuf, String)> {
    std::fs::create_dir_all(d).map_err(at(d))?;
    let m = std::fs::symlink_metadata(d).map_err(at(d))?;
    if m.file_type().is_symlink() {
        return Err((d.to_path_buf(), LINK_REFUSED.into()));
    }
    if !m.is_dir() {
        return Err((d.to_path_buf(), "is not a folder".into()));
    }
    let f = d.join("SKILL.md");
    match std::fs::symlink_metadata(&f) {
        Ok(m) if m.file_type().is_symlink() => return Err((f, LINK_REFUSED.into())),
        Ok(m) if !m.is_file() => return Err((f, "is not a file".into())),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err((f, e.to_string())),
    }
    // A new file renamed over the old one: replaces it whole, and never
    // writes through anything at that name. The temporary file is made
    // fresh (`create_new`, which never follows a link): whatever was left
    // at its name, a link included, is removed first, not written through.
    let tmp = d.join(format!(".SKILL.md.{}.tmp", std::process::id()));
    if std::fs::symlink_metadata(&tmp).is_ok() {
        std::fs::remove_file(&tmp).map_err(|e| (tmp.clone(), e.to_string()))?;
    }
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| (tmp.clone(), e.to_string()))?;
    let written = io::Write::write_all(&mut out, SKILL_MD.as_bytes())
        .and_then(|()| out.sync_all())
        .and_then(|()| {
            // Closed first: Windows may refuse to rename an open file.
            drop(out);
            std::fs::rename(&tmp, &f)
        });
    if let Err(e) = written {
        std::fs::remove_file(&tmp).ok();
        return Err((f, e.to_string()));
    }
    Ok(f)
}

const LINK_REFUSED: &str =
    "is a symbolic link: the skill is written only into a real folder (remove the link, or use --target or --project)";

/// Remove the skill from each of `dirs`: its `SKILL.md`, then the folder
/// if nothing else is in it. The files removed. A folder or `SKILL.md`
/// that is missing, a symbolic link or not what it should be is not the
/// skill this installed, and is left alone; nothing is followed.
pub(crate) fn uninstall(dirs: &[PathBuf]) -> Result<Vec<PathBuf>, Stopped> {
    let mut done = vec![];
    for d in dirs {
        let gone = |e: &io::Error| {
            matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            )
        };
        match std::fs::symlink_metadata(d) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => continue,
            Err(e) if gone(&e) => continue,
            Err(e) => {
                return Err(Stopped {
                    done,
                    path: d.clone(),
                    error: e.to_string(),
                })
            }
        }
        let f = d.join("SKILL.md");
        match std::fs::symlink_metadata(&f) {
            Ok(m) if m.is_file() => {}
            Ok(_) => continue,
            Err(e) if gone(&e) => continue,
            Err(e) => {
                return Err(Stopped {
                    done,
                    path: f,
                    error: e.to_string(),
                })
            }
        }
        if let Err(e) = std::fs::remove_file(&f) {
            return Err(Stopped {
                done,
                path: f,
                error: e.to_string(),
            });
        }
        done.push(f);
        // Only an empty folder goes: anything else in it is the user's.
        std::fs::remove_dir(d).ok();
    }
    Ok(done)
}

/// The user's home folder.
pub(crate) fn home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A dotfile manager's links are never written or deleted through.
    #[cfg(unix)]
    #[test]
    fn links_are_refused_on_install_and_left_on_uninstall() {
        use std::os::unix::fs::symlink;
        let t = tempfile::tempdir().unwrap();
        let elsewhere = t.path().join("dotfiles");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("SKILL.md"), "theirs").unwrap();
        // The skill folder is a link.
        let d = t.path().join("a").join("skills").join(NAME);
        std::fs::create_dir_all(d.parent().unwrap()).unwrap();
        symlink(&elsewhere, &d).unwrap();
        let e = install(std::slice::from_ref(&d)).unwrap_err();
        assert_eq!(e.path, d);
        assert!(e.error.contains("symbolic link"), "{}", e.error);
        assert!(uninstall(std::slice::from_ref(&d)).unwrap().is_empty());
        assert_eq!(
            std::fs::read(elsewhere.join("SKILL.md")).unwrap(),
            b"theirs"
        );
        // SKILL.md is a link.
        let d2 = t.path().join("b").join("skills").join(NAME);
        std::fs::create_dir_all(&d2).unwrap();
        symlink(elsewhere.join("SKILL.md"), d2.join("SKILL.md")).unwrap();
        let e = install(std::slice::from_ref(&d2)).unwrap_err();
        assert_eq!(e.path, d2.join("SKILL.md"));
        assert!(uninstall(std::slice::from_ref(&d2)).unwrap().is_empty());
        assert_eq!(
            std::fs::read(elsewhere.join("SKILL.md")).unwrap(),
            b"theirs"
        );
        // A link planted at the temporary file's name is not written
        // through.
        let d3 = t.path().join("p").join("skills").join(NAME);
        std::fs::create_dir_all(&d3).unwrap();
        let tmp = d3.join(format!(".SKILL.md.{}.tmp", std::process::id()));
        symlink(elsewhere.join("SKILL.md"), &tmp).unwrap();
        assert_eq!(
            install(std::slice::from_ref(&d3)).unwrap(),
            vec![d3.join("SKILL.md")]
        );
        assert_eq!(
            std::fs::read(elsewhere.join("SKILL.md")).unwrap(),
            b"theirs"
        );
        assert_eq!(
            std::fs::read_to_string(d3.join("SKILL.md")).unwrap(),
            SKILL_MD
        );
        assert!(std::fs::symlink_metadata(&tmp).is_err());
        // A file where a folder should be: not installed there.
        let f = t.path().join("c");
        std::fs::write(&f, "x").unwrap();
        let under_file = f.join("skills").join(NAME);
        assert!(uninstall(&[under_file]).unwrap().is_empty());
    }

    /// `.gitattributes` keeps it LF on a Windows checkout too, so every
    /// platform embeds the same bytes.
    #[test]
    fn the_skill_is_embedded_with_lf_line_endings() {
        assert!(!SKILL_MD.contains('\r'));
    }

    #[test]
    fn the_skill_has_frontmatter_naming_it() {
        let front = SKILL_MD.strip_prefix("---\n").unwrap();
        let (front, _) = front.split_once("\n---\n").unwrap();
        assert!(front.lines().any(|l| l == "name: markaround"));
        assert!(front.lines().any(|l| l.starts_with("description: ")));
    }

    #[test]
    fn harness_folders_choose_the_locations() {
        let h = tempfile::tempdir().unwrap();
        let home = h.path();
        assert_eq!(targets(home, None), [Target::Agents], "none found");
        std::fs::create_dir(home.join(".claude")).unwrap();
        assert_eq!(targets(home, None), [Target::Claude]);
        std::fs::create_dir(home.join(".gemini")).unwrap();
        assert_eq!(targets(home, None), [Target::Claude, Target::Agents]);
        assert_eq!(targets(home, Some(Target::Agents)), [Target::Agents]);
        let d = dirs(home, &[Target::Claude]);
        assert_eq!(d, [home.join(".claude").join("skills").join("markaround")]);
    }
}
