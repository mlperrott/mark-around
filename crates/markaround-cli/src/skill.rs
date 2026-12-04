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

/// Write `SKILL.md` into each of `dirs`, creating them. The files written.
pub(crate) fn install(dirs: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    dirs.iter()
        .map(|d| {
            std::fs::create_dir_all(d)?;
            let f = d.join("SKILL.md");
            std::fs::write(&f, SKILL_MD)?;
            Ok(f)
        })
        .collect()
}

/// Remove the skill from each of `dirs`: its `SKILL.md`, then the folder
/// if nothing else is in it. The files removed.
pub(crate) fn uninstall(dirs: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    let mut removed = vec![];
    for d in dirs {
        let f = d.join("SKILL.md");
        match std::fs::remove_file(&f) {
            Ok(()) => removed.push(f),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        }
        // Only an empty folder goes: anything else in it is the user's.
        std::fs::remove_dir(d).ok();
    }
    Ok(removed)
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
