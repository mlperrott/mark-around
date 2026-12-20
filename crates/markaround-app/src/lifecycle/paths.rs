//! Document paths: one form for each file, through links, and the short
//! form the status bar shows.

use super::*;

/// The user's home directory (`%USERPROFILE%` on Windows, else `$HOME`)
/// as set, and its canonical form when that differs: a linked home, or
/// on Windows the case and verbatim form canonical Document paths have.
/// Read once.
pub(super) fn homes() -> &'static [PathBuf] {
    static HOMES: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    HOMES.get_or_init(|| {
        let key = if cfg!(target_os = "windows") {
            "USERPROFILE"
        } else {
            "HOME"
        };
        let Some(home) = std::env::var_os(key).filter(|v| !v.is_empty()) else {
            return Vec::new();
        };
        let home = PathBuf::from(home);
        let canon = std::fs::canonicalize(&home).ok().filter(|c| *c != home);
        std::iter::once(home).chain(canon).collect()
    })
}

/// `p` without a Windows verbatim prefix, which canonical paths there
/// carry: `\\?\C:\x` is `C:\x`, and `\\?\UNC\host\share\x` is
/// `\\host\share\x`. Other paths, on every platform, are unchanged.
pub(super) fn unverbatim(p: &Path) -> std::borrow::Cow<'_, Path> {
    use std::borrow::Cow;
    let Some(s) = p.to_str() else {
        return Cow::Borrowed(p);
    };
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return Cow::Owned(PathBuf::from(format!(r"\\{rest}")));
    }
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        let b = rest.as_bytes();
        let drive = b.first().is_some_and(u8::is_ascii_alphabetic)
            && b.get(1) == Some(&b':')
            && b.get(2).is_none_or(|&c| c == b'\\');
        if drive {
            return Cow::Borrowed(Path::new(rest));
        }
    }
    Cow::Borrowed(p)
}

/// The canonical path `p` as a user would name it: without a verbatim
/// prefix, under which Windows takes neither `/` nor `..`, unless the path
/// is too long for Windows to take without one.
pub(crate) fn plain(p: &Path) -> PathBuf {
    const MAX_PATH: usize = 260;
    let plain = unverbatim(p);
    if plain.as_os_str().len() < MAX_PATH {
        plain.into_owned()
    } else {
        p.to_path_buf()
    }
}

/// `path` strictly inside `base`, as the names between them: none when it
/// is not, or when the remainder steps out again with `..` (`strip_prefix`
/// is lexical, so `notes/../other/b.md` would pass as "inside" `notes`).
fn below(path: &Path, base: &Path) -> Option<PathBuf> {
    let (path, base) = (unverbatim(path), unverbatim(base));
    let rest = path.strip_prefix(&*base).ok()?;
    let mut parts = rest.components().peekable();
    let named =
        parts.peek().is_some() && parts.all(|c| matches!(c, std::path::Component::Normal(_)));
    named.then(|| rest.to_path_buf())
}

/// A Document's path as its status bar shows it, without the user's name
/// where it can be left out: relative to the window's Folder when the
/// Document is inside it, else with a home shortened to `~`, else in full.
/// `path` is the path it was opened by, `canon` its canonical form; the
/// Folder is canonical, so it is compared with `canon`. A relative `path`,
/// or one with `.` or `..`, is shown by `canon`. `homes` are compared with
/// both, so a linked home or one spelt in another case still matches.
/// Windows verbatim prefixes are never shown. Joined with `sep`, the
/// platform's separator.
pub(super) fn status_path(
    path: &Path,
    canon: &Path,
    folder: Option<&Path>,
    homes: &[PathBuf],
    sep: char,
) -> String {
    let join = |rest: &Path| {
        rest.components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(&sep.to_string())
    };
    if let Some(rest) = folder.and_then(|f| below(canon, f)) {
        return join(&rest);
    }
    let plain = path.is_absolute()
        && path.components().all(|c| {
            !matches!(
                c,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        });
    let shown = if plain { path } else { canon };
    for p in [shown, canon] {
        if let Some(rest) = homes.iter().find_map(|h| below(p, h)) {
            return format!("~{sep}{}", join(&rest));
        }
    }
    unverbatim(shown).display().to_string()
}

/// The canonical form of a Document's path, also for a file not created
/// yet: its directory resolved, then its name. Two spellings of one file get
/// the same key, so it is never open twice or journaled twice. A link to a
/// file not created yet keys that file, as saving through it writes there.
pub(crate) fn canonical_path(p: &Path) -> PathBuf {
    resolve_links(p).unwrap_or_else(|_| lexical(p))
}

/// Lexically absolute and normalized (`.` and `..` folded), without
/// resolving symlinks: how the user named a path.
pub(crate) fn lexical(p: &Path) -> PathBuf {
    join_folded(Path::new(""), &absolute(p))
}

fn absolute(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(p)
    }
}

/// Links followed before giving up, as Linux does: a loop never ends.
const MAX_LINKS: usize = 40;

/// `p` with every link in it followed, also one that leads to a file not
/// created yet. Component by component: what exists is resolved (links
/// followed), what does not yet is added as named. `out` never holds a
/// link, so a `..` is always its parent: `link/../new.md` is the link
/// target's sibling, and `nope/../new.md` (nope missing) is `new.md` here.
/// Fails on a loop of links, or a link that can't be read.
pub(crate) fn resolve_links(p: &Path) -> std::io::Result<PathBuf> {
    if let Ok(c) = std::fs::canonicalize(p) {
        return Ok(c);
    }
    let pieces = |p: &Path| -> Vec<PathBuf> {
        p.components()
            .rev()
            .map(|c| PathBuf::from(c.as_os_str()))
            .collect()
    };
    // Still to walk, the next one last.
    let mut rest = pieces(&absolute(p));
    let mut out = PathBuf::new();
    let mut hops = 0;
    while let Some(piece) = rest.pop() {
        let next = join_folded(&out, &piece);
        let named = !matches!(
            piece.components().next(),
            Some(std::path::Component::CurDir | std::path::Component::ParentDir) | None
        );
        out = match std::fs::symlink_metadata(&next) {
            Ok(m) if named && m.file_type().is_symlink() => {
                hops += 1;
                if hops > MAX_LINKS {
                    return Err(std::io::Error::other(format!(
                        "too many levels of symbolic links at {}",
                        p.display()
                    )));
                }
                // Walk the target in its place, from the link's folder (an
                // absolute target replaces it).
                rest.extend(pieces(&std::fs::read_link(&next)?));
                continue;
            }
            Ok(_) => std::fs::canonicalize(&next).unwrap_or(next),
            Err(_) => next,
        };
    }
    Ok(out)
}

/// `dir` joined with `rel`, its `.` and `..` folded away lexically, as the
/// OS folds them where `dir` holds no link. Windows never folds them in a
/// `\\?\` path, which `fs::canonicalize` gives: a save there would fail.
pub(super) fn join_folded(dir: &Path, rel: &Path) -> PathBuf {
    let mut out = dir.to_path_buf();
    for c in rel.components() {
        match c {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}
