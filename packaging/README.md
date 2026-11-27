# Packaging

Metadata for opening `.md` files with MarkAround (PRD 4.6). No installers or
signing yet: those arrive with v1.0, with the `.icns`/`.ico` icons generated
from `assets/icon.svg`.

Every platform starts the app with the opened files as arguments, or (macOS)
sends them to the running app. A file inside a Folder already open in a
window opens as a tab there; any other file opens as a Loose Document in its
own window.

## macOS

`cargo bundle --profile dist -p markaround-app` (cargo-bundle 0.12 or later;
`cargo install cargo-bundle --locked`), run from the repository root, builds `MarkAround.app` from
`[package.metadata.bundle]` in `crates/markaround-app/Cargo.toml`. It splices
[`macos/document-types.plist`](macos/document-types.plist) into the
bundle's `Info.plist` verbatim, so that file is a fragment of keys, not a
whole plist. cargo-bundle resolves that path from the working directory and
silently skips a missing file, so run it from the root or the document types
vanish. `CFBundleDocumentTypes` declares MarkAround an Editor
for `net.daringfireball.markdown`, and `UTImportedTypeDeclarations` declares
that type (`.md`, `.markdown`, `.mdown`, `.mkd`) on systems that lack it.

Finder then lists MarkAround under Open With, and the user can make it the
default. Files opened while the app runs reach it through GPUI's open-URLs
callback, not a new process.

The bundle identifier `com.markaround.MarkAround` is a placeholder until the
signing identity exists.

## Windows

Windows 10 and later do not let an app make itself the default handler; it
registers as a candidate and the user chooses it under Open with.
[`windows/markaround-md.reg`](windows/markaround-md.reg) writes those keys
for the current user, for development: a ProgID `MarkAround.Markdown` whose
open command passes `"%1"`, listed under `.md` and `.markdown`
`OpenWithProgids`. The installer will write the same keys.

The taskbar icon comes from the executable's icon resource (ID 1), which the
`.ico` pipeline will embed.

## Linux (development only; not a release target)

[`linux/markaround.desktop`](linux/markaround.desktop) declares
`MimeType=text/markdown`. Its name matches the app id the windows set
(`markaround`), so desktops match windows to it. To try it:

```sh
cp packaging/linux/markaround.desktop ~/.local/share/applications/
cp assets/icon.svg ~/.local/share/icons/hicolor/scalable/apps/markaround.svg
update-desktop-database ~/.local/share/applications
xdg-mime default markaround.desktop text/markdown   # optional
```

`markaround-app` must be on `PATH`. On X11 the window icon is also set
directly from the embedded SVG.

## One process per launch

On Linux and Windows each opened file starts a new process, with its own
windows. Forwarding a second launch to the running app is not done yet, so
the same file can be open in two processes; each still keeps one Editor per
file within itself.
