//! On Windows targets, embeds the app icon as icon resource 1 (the taskbar,
//! the window and Explorer read it from there) and the version information
//! whose FileDescription names the app in "Open with" and Task Manager.
//! Other targets need nothing from here.

use std::env;
use std::io;
use std::path::PathBuf;

fn main() -> io::Result<()> {
    // Absolute, with native separators: the resource compiler resolves a
    // relative path against the generated .rc file, not this crate.
    let manifest_dir = env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other("CARGO_MANIFEST_DIR is not set"))?;
    let icon = manifest_dir
        .join("..")
        .join("..")
        .join("packaging")
        .join("icons")
        .join("markaround.ico");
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
