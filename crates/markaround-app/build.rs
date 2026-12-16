//! Compresses the third-party licence list into the binary (the About
//! dialog; `about.rs`): as text it is half a megabyte, over the room left
//! in the 100 MB budget (PRD 3); deflated it is about 40 KB.
//!
//! On Windows targets, also embeds the app icon as icon resource 1 (the
//! taskbar, the window and Explorer read it from there) and the version
//! information whose FileDescription names the app in "Open with" and Task
//! Manager.

use std::env;
use std::io;
use std::path::PathBuf;

fn main() -> io::Result<()> {
    // Absolute, with native separators: the resource compiler resolves a
    // relative path against the generated .rc file, not this crate.
    let manifest_dir = env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("CARGO_MANIFEST_DIR is not set"))?;
    let packaging = manifest_dir.join("..").join("..").join("packaging");
    let licenses = packaging.join("licenses").join("third-party-licenses.txt");
    println!("cargo:rerun-if-changed={}", licenses.display());
    let out_dir = env::var_os("OUT_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("OUT_DIR is not set"))?;
    let text = std::fs::read(&licenses)?;
    std::fs::write(
        out_dir.join("third-party-licenses.deflate"),
        miniz_oxide::deflate::compress_to_vec(&text, 10),
    )?;

    let icon = packaging.join("icons").join("markaround.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", icon.display());
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return Ok(());
    }
    let icon = icon
        .to_str()
        .ok_or_else(|| io::Error::other("the icon path is not UTF-8"))?;
    let mut res = winresource::WindowsResource::new();
    res.set_icon(icon) // resource ID 1
        .set("FileDescription", "MarkAround")
        .set("ProductName", "MarkAround")
        .set("CompanyName", "Mark Perrott")
        .set(
            "LegalCopyright",
            "Copyright 2026 Mark Perrott. Licensed under the Apache License 2.0.",
        )
        .set("OriginalFilename", "markaround-app.exe");
    // Into the app binary only: plain compile() passes the resource to every
    // target's link (tests, examples), which have no use for it.
    res.compile_for("markaround-app")
}
