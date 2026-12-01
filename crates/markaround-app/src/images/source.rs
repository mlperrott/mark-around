//! Where an image destination points (PRD 4.3).
//!
//! The policy, for a local editor: a local image may be any regular file
//! the user can read, wherever it is (`..` and symlinks are followed, as a
//! shell would). A relative path resolves against the Document's folder.
//! Only `http(s)://` destinations are remote, and they load only with the
//! user's consent. `file://` URLs on this machine are local paths; any
//! other scheme (`data:`, `ftp:`, `javascript:` ...) is not loaded.

use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum ImageSource {
    /// A file on this machine: absolute and lexically normalized.
    Local(PathBuf),
    /// An `http` or `https` URL, as written.
    Remote(String),
    /// Not loaded; why, for the error chip.
    Invalid(String),
}

/// Resolve an image destination found in the Document at `doc`.
pub(crate) fn resolve(dest: &str, doc: Option<&Path>) -> ImageSource {
    let mut dest = dest.trim();
    // pulldown-cmark drops the brackets of `<…>`; text from elsewhere may
    // still have them.
    if let Some(inner) = dest.strip_prefix('<').and_then(|d| d.strip_suffix('>')) {
        dest = inner.trim();
    }
    if dest.is_empty() {
        return ImageSource::Invalid("No image path".into());
    }
    if let Some((scheme, rest)) = scheme_of(dest) {
        if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
            return if rest.starts_with("//") && rest.len() > 2 {
                ImageSource::Remote(dest.to_string())
            } else {
                ImageSource::Invalid(format!("Not a web address: {dest}"))
            };
        }
        if scheme.eq_ignore_ascii_case("file") {
            return file_url(rest).map_or_else(
                || ImageSource::Invalid(format!("Only file URLs on this computer load: {dest}")),
                ImageSource::Local,
            );
        }
        return ImageSource::Invalid(format!("Images from {scheme}: are not loaded"));
    }
    let path = dest.split(['?', '#']).next().unwrap_or("");
    let path = super::super::live::percent_decode(path);
    // Markdown written on Windows uses `\`; on other systems it is almost
    // never part of a file name.
    let path = path.replace('\\', "/");
    if path.is_empty() {
        return ImageSource::Invalid(format!("No image path: {dest}"));
    }
    let p = Path::new(&path);
    if is_absolute(&path) {
        return ImageSource::Local(normalize(p));
    }
    let Some(dir) = doc.and_then(Path::parent) else {
        return ImageSource::Invalid("Save the Document to show relative images".into());
    };
    ImageSource::Local(normalize(&dir.join(p)))
}

/// A URL scheme, as `link_target` recognizes one: two or more characters,
/// so `C:` stays a Windows drive.
fn scheme_of(dest: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = dest.split_once(':')?;
    let ok = scheme.len() > 1
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    ok.then_some((scheme, rest))
}

/// The path of a `file:` URL's rest (after `file:`) on this machine: no
/// host, or `localhost`.
fn file_url(rest: &str) -> Option<PathBuf> {
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let path = match rest.strip_prefix("//") {
        Some(r) => {
            let (host, path) = r.split_at(r.find('/')?);
            if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
                return None;
            }
            path
        }
        None => rest,
    };
    let path = super::super::live::percent_decode(path);
    // `file:///C:/x.png` names a Windows drive.
    let path = match path.strip_prefix('/') {
        Some(p) if p.get(1..2) == Some(":") => p.to_string(),
        _ => path,
    };
    is_absolute(&path).then(|| normalize(Path::new(&path)))
}

/// Absolute here, or a Windows drive path (`C:/x`, `C:\x`) on any system.
fn is_absolute(path: &str) -> bool {
    let b = path.as_bytes();
    let drive =
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\');
    path.starts_with('/') || drive || Path::new(path).is_absolute()
}

/// Fold `.` and `..` without touching the file system, so one image named
/// two ways is one cache entry.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                // Above the root is the root.
                if !out.pop() && !out.has_root() {
                    out.push("..");
                }
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> PathBuf {
        PathBuf::from("/notes/sub/doc.md")
    }

    fn local(p: &str) -> ImageSource {
        ImageSource::Local(PathBuf::from(p))
    }

    #[test]
    fn relative_paths_resolve_against_the_documents_folder() {
        let d = Some(doc());
        let r = |s: &str| resolve(s, d.as_deref());
        assert_eq!(r("pic.png"), local("/notes/sub/pic.png"));
        assert_eq!(r("./img/pic.png"), local("/notes/sub/img/pic.png"));
        assert_eq!(r("../assets/pic.png"), local("/notes/assets/pic.png"));
        assert_eq!(r("../../../up.png"), local("/up.png"));
        assert_eq!(r("img/pic.png?v=2#frag"), local("/notes/sub/img/pic.png"));
        assert!(matches!(resolve("pic.png", None), ImageSource::Invalid(_)));
    }

    #[test]
    fn percent_escapes_and_angle_brackets() {
        let d = Some(doc());
        let r = |s: &str| resolve(s, d.as_deref());
        assert_eq!(r("my%20pic.png"), local("/notes/sub/my pic.png"));
        assert_eq!(r("<my pic.png>"), local("/notes/sub/my pic.png"));
        assert_eq!(r("caf%C3%A9.png"), local("/notes/sub/café.png"));
        // Not UTF-8 once decoded: kept as written.
        assert_eq!(r("%zz%ff.png"), local("/notes/sub/%zz%ff.png"));
    }

    #[test]
    fn windows_separators_and_drives() {
        let d = Some(doc());
        let r = |s: &str| resolve(s, d.as_deref());
        assert_eq!(r("img\\pic.png"), local("/notes/sub/img/pic.png"));
        assert_eq!(r("..\\pic.png"), local("/notes/pic.png"));
        // A drive path is absolute, never `C:` relative to the Document.
        assert!(
            matches!(r("C:\\x\\pic.png"), ImageSource::Local(p) if p.to_string_lossy().contains("pic.png") && !p.starts_with("/notes"))
        );
    }

    #[test]
    fn absolute_paths_and_file_urls_are_local() {
        let d = Some(doc());
        let r = |s: &str| resolve(s, d.as_deref());
        assert_eq!(r("/abs/pic.png"), local("/abs/pic.png"));
        assert_eq!(r("file:///abs/my%20pic.png"), local("/abs/my pic.png"));
        assert_eq!(r("file://localhost/abs/pic.png"), local("/abs/pic.png"));
        assert!(matches!(
            r("file://server/share/pic.png"),
            ImageSource::Invalid(_)
        ));
        assert!(matches!(r("file:pic.png"), ImageSource::Invalid(_)));
    }

    #[test]
    fn only_web_urls_are_remote() {
        let d = Some(doc());
        let r = |s: &str| resolve(s, d.as_deref());
        assert_eq!(
            r("https://e.com/a.png"),
            ImageSource::Remote("https://e.com/a.png".into())
        );
        assert_eq!(
            r("HTTP://e.com/a.png"),
            ImageSource::Remote("HTTP://e.com/a.png".into())
        );
        for bad in [
            "https:a.png",
            "data:image/png;base64,AA",
            "ftp://e.com/a.png",
            "javascript:x",
            "",
        ] {
            assert!(matches!(r(bad), ImageSource::Invalid(_)), "{bad}");
        }
    }
}
