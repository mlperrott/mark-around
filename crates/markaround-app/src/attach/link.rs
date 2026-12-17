//! An image's alt text and link destination, as written in the Document.

use super::*;
use std::path::{Component, Prefix};

/// The alt text for image file `p`: its name without the extension, with
/// what Markdown would read as syntax escaped and line breaks as spaces.
pub(super) fn alt_text(p: &Path) -> String {
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut out = String::with_capacity(stem.len());
    for c in stem.chars() {
        if c.is_control() {
            out.push(' ');
            continue;
        }
        // `&` too: `&copy;` in alt text reads as an entity.
        if matches!(c, '\\' | '[' | ']' | '*' | '`' | '<' | '&') {
            out.push('\\');
        }
        out.push(c);
    }
    out.trim().to_string()
}

/// One path component as written in a link: UTF-8, with the characters
/// listed in the docs of `attach.rs` `%XX`-escaped. A `\\` is refused.
fn encode(part: &std::ffi::OsStr) -> Result<String, String> {
    let s = part
        .to_str()
        .ok_or_else(|| "its path is not UTF-8 text, which a link can't name".to_string())?;
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        // The canvas reads `\` as `/`, as Markdown written on Windows means.
        if c == '\\' {
            return Err("its name has a \\ in it, which a link can't name".into());
        }
        if c.is_whitespace() || c.is_control() || " %?#()<>:&".contains(c) {
            let mut buf = [0u8; 4];
            for b in c.encode_utf8(&mut buf).bytes() {
                out.push_str(&format!("%{b:02X}"));
            }
        } else {
            out.push(c);
        }
    }
    Ok(out)
}

/// The link to `target` from a Document in folder `doc_dir` (both
/// canonical): relative when they share a folder below the root, else
/// absolute.
pub(super) fn link_dest(target: &Path, doc_dir: &Path) -> Result<String, String> {
    let t: Vec<Component> = target.components().collect();
    let d: Vec<Component> = doc_dir.components().collect();
    let common = t.iter().zip(&d).take_while(|(a, b)| a == b).count();
    let shared = t
        .iter()
        .take(common)
        .any(|c| matches!(c, Component::Normal(_)));
    if !shared {
        return absolute_dest(target);
    }
    let mut parts: Vec<String> = vec!["..".into(); d.len() - common];
    for c in t.iter().skip(common) {
        match c {
            Component::Normal(s) => parts.push(encode(s)?),
            // Canonical paths have no `.`, `..` or second root.
            _ => return absolute_dest(target),
        }
    }
    // `a:b.png` reads back as a Windows drive-relative path, which the
    // canvas refuses: `./a:b.png` does not.
    let drive_like = parts.first().is_some_and(|p| {
        p.len() > 1 && p.as_bytes()[0].is_ascii_alphabetic() && p.get(1..4) == Some("%3A")
    });
    if drive_like {
        parts.insert(0, ".".into());
    }
    Ok(parts.join("/"))
}

/// `target` (canonical) as an absolute link: `/` separators, and a
/// Windows drive as `C:`. A path on another machine can't be linked: the
/// canvas never loads one.
pub(super) fn absolute_dest(target: &Path) -> Result<String, String> {
    let mut out = String::new();
    for c in target.components() {
        match c {
            Component::Prefix(p) => match p.kind() {
                Prefix::Disk(d) | Prefix::VerbatimDisk(d) => {
                    out.push(char::from(d));
                    out.push(':');
                }
                _ => return Err("it is on another computer, which a link can't name".into()),
            },
            Component::RootDir => out.push('/'),
            Component::Normal(s) => {
                if !out.is_empty() && !out.ends_with('/') {
                    out.push('/');
                }
                out.push_str(&encode(s)?);
            }
            Component::CurDir | Component::ParentDir => {}
        }
    }
    Ok(out)
}
