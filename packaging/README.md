# Packaging

The installers (PRD 6, v1.0): a macOS `.dmg` and a Windows installer `.exe`,
each signed, with icons generated from `assets/icon.svg`. Both also register
MarkAround for `.md` files (PRD 4.6).

Both also ship `markaround`, the command-line tool Agents use to work with
the open Documents (PRD 4.9), next to the app and on `PATH`: see
[The command-line tool](#the-command-line-tool).

Every platform starts the app with the opened files as arguments, or (macOS)
sends them to the running app. A file inside a Folder already open in a
window opens as a tab there; any other file opens as a Loose Document in
the window used last, or in a new window if none is open.

| Artifact | Built by | Signed with |
|---|---|---|
| `MarkAround-<version>-macos-universal.dmg` | `scripts/package-macos` | Developer ID, notarized; else ad-hoc |
| `MarkAround-<version>-windows-x64-installer.exe` | `scripts/package-windows.ps1` | Authenticode certificate; else a throwaway self-signed one |
| `MarkAround-<version>-windows-x64.msix` | `scripts/package-msix.ps1` | Unsigned: the Microsoft Store signs it |

The scripts write to `dist/`. The
[release workflow](../.github/workflows/release.yml) runs them: by hand
(Actions > release > Run workflow) for artifacts, or on a pushed tag
`v<version>` (the `Cargo.toml` version) to also attach the `.dmg` and the
installer `.exe`, with `SHA256SUMS.txt`, to a draft GitHub Release. The
`.msix` is only a workflow artifact. It never runs on PRs: these are
slow, uncached release builds.

## Icons

[`icons/markaround.icns`](icons/) and `icons/markaround.ico` are generated
from `assets/icon.svg` by `scripts/make-icons`, which runs a small workspace
tool (`crates/markaround-icons`, not shipped) on resvg. Both files hold PNG
images only. The `.ico` artwork fills its canvas (16 to 256 px); the `.icns`
artwork fills the central 824 of 1024 px, Apple's icon grid, so it matches
other apps in the Dock.

The generated files are **committed**, not made in CI: `cargo bundle` and
`build.rs` read them from disk, so every build, local ones included, works
without an extra step. After changing the SVG, run `scripts/make-icons` and
commit what it writes (the icons, the Store package's images in
`windows/msix/Assets`, and the website's favicons in `site/`); `crates/markaround-icons/tests/fresh.rs` (part of
`scripts/check`) fails while they are stale.

The artwork is the Bouncy Hash Critter (PRD 4.8). `assets/icon-mono.svg`
is the same drawing in `currentColor` without the tile, for the app's empty
states and About dialog; `crates/markaround-icons/tests/mono.rs` keeps the
two drawings in step.

The Windows executable embeds the `.ico` as icon resource 1, which the
taskbar and window use, plus version information whose FileDescription
("MarkAround") names the app in Open with and Task Manager. The app's
`build.rs` does this with `winresource` (MIT), only when the target is
Windows.

## Third-party licences

The About dialog lists the third-party crates MarkAround ships and their
licence texts, as their licences ask. `scripts/make-licenses` generates the
list with [cargo-about](https://github.com/EmbarkStudios/cargo-about)
(MIT/Apache-2.0; `cargo install cargo-about --locked --features cli
--version 0.9.3`) from [`licenses/about.toml`](licenses/about.toml) and the
template [`licenses/about.hbs`](licenses/about.hbs): the release platforms'
and Linux's normal dependencies, each licence text once after the crates
that use it. It writes two files, both **committed**, like the icons, so a
build needs neither cargo-about nor the network:

- `licenses/third-party-licenses.txt`, the list. `build.rs` deflates it
  into the binary (about 500 KB of text, about 40 KB deflated: the 100 MB
  budget has little room) and the dialog inflates it when first shown.
- `licenses/not-shipped.txt`, every other package in `Cargo.lock`: test and
  build tools, and crates for other platforms.

After a change to `Cargo.lock`, run `scripts/make-licenses` and commit both
files. A test in `crates/markaround-app/src/about.rs` (part of
`scripts/check`) fails while any `Cargo.lock` package is in neither file,
or either names a package `Cargo.lock` no longer has. cargo-about fetches
the licence files a few crates leave out of their packages, so the script
needs the network.

## macOS

`scripts/package-macos` (on a Mac; `--native` builds only the Mac's own
architecture, faster) does each step:

1. `cargo build --profile dist` builds the app for `aarch64` and `x86_64`,
   and `lipo` joins them into a universal binary. `cargo bundle --binary-path`
   (cargo-bundle 0.12.0: `cargo install cargo-bundle --locked --version
   0.12.0`) wraps it in `MarkAround.app` from `[package.metadata.bundle]` in
   `crates/markaround-app/Cargo.toml`; left to build by itself, cargo bundle
   would build every workspace member. It splices
   [`macos/document-types.plist`](macos/document-types.plist) into the
   bundle's `Info.plist` verbatim, so that file is a fragment of keys, not a
   whole plist. `CFBundleDocumentTypes` declares MarkAround an Editor for
   `net.daringfireball.markdown`, and `UTImportedTypeDeclarations` declares
   that type (`.md`, `.markdown`, `.mdown`, `.mkd`) on systems that lack it.
   cargo-bundle resolves the metadata's paths (plist, icon, `LICENSE` and
   `NOTICE` resources) from the working directory and silently skips a
   missing one, so the script runs from the root and then checks that each
   arrived.
   The command-line tool is built the same way (`-p markaround-cli`,
   universal through `lipo`) and copied into `Contents/MacOS/markaround`,
   beside `markaround-app`.
2. `codesign` signs `Contents/MacOS/markaround` first (a bundle's
   signature covers the code inside it, which must already be signed), then
   the app: with a Developer ID, using the hardened runtime,
   [`macos/entitlements.plist`](macos/entitlements.plist) (empty: the app
   needs no exception) and a secure timestamp; without one, ad-hoc (`-`).
3. `hdiutil` makes the `.dmg`: the app beside a link to `/Applications`. With
   a Developer ID the image is signed too.
4. With a Developer ID and the Apple credentials, `xcrun notarytool submit
   --wait` notarizes the `.dmg` and `xcrun stapler` staples the ticket to
   it. Otherwise the script logs that notarization was skipped.

An ad-hoc signed app runs on the Mac that built it. Elsewhere Gatekeeper
blocks it as from an unidentified developer: Control-click > Open, or
`xattr -dr com.apple.quarantine MarkAround.app`, lets a tester through.

Finder lists MarkAround under Open With, and the user can make it the
default. Files opened while the app runs reach it through GPUI's open-URLs
callback, not a new process.

The bundle identifier is `com.pezzasoft.mark-around` (matching the Windows
Store identity `Pezzasoft.mark-around`). Do not change it after release:
macOS keys the user's settings, permissions and the notarization record to
it, so changing it later strands them.

### Homebrew Cask (`pezzasoft/homebrew-tap`)

macOS users can install MarkAround via Homebrew from the Pezzasoft tap:

```sh
brew install --cask pezzasoft/tap/markaround
```

The canonical cask template lives in [`homebrew/markaround.rb.in`](homebrew/markaround.rb.in).
It installs `MarkAround.app` and links `Contents/MacOS/markaround` onto
Homebrew's `bin` directory so the Agent CLI works immediately without running
*Install Command-Line Tool…* (`markaround` canonicalizes `current_exe()` to
find `MarkAround.app`).

The [Homebrew workflow](../.github/workflows/homebrew.yml) runs when a
non-prerelease GitHub Release is published (or by hand via `workflow_dispatch`),
reads the `.dmg` digest from `SHA256SUMS.txt`, renders
`homebrew/markaround.rb.in`, and commits `Casks/markaround.rb` to
`pezzasoft/homebrew-tap` using the `HOMEBREW_TAP_TOKEN` secret. Once the
repository meets Homebrew's notability criteria for `homebrew/cask`, the same
cask can be submitted upstream.

## Windows

`scripts/package-windows.ps1` (PowerShell 7 or Windows PowerShell 5.1; needs
the Rust MSVC toolchain, the Windows SDK for `rc.exe` and `signtool.exe`, and
[NSIS](https://nsis.sourceforge.io) 3.08 or later) builds
`markaround-app.exe` and the command-line tool `markaround.exe` with the
`dist` profile, signs both, and builds the
installer from [`windows/markaround.nsi`](windows/markaround.nsi). makensis
signs the uninstaller and the installer itself, through `!uninstfinalize`
and `!finalize`, with [`windows/sign.ps1`](windows/sign.ps1).

The installer is per user: no administrator prompt, installed in
`%LOCALAPPDATA%\Programs\MarkAround`, with a Start menu shortcut and an entry
in Settings > Apps whose uninstaller removes everything it wrote.
`markaround.exe` is installed beside the app, and the install folder is
added to the user's own `PATH` (`HKCU\Environment\Path`) by
[`windows/path.ps1`](windows/path.ps1), which the installer and uninstaller
carry and run: NSIS's own strings stop at 1024 characters and would cut a
long `PATH` short, so the script reads and writes the value whole through
.NET, keeps `%VARIABLES%` unexpanded and writes `REG_EXPAND_SZ`. The
uninstaller takes the folder off again. Both then broadcast
`WM_SETTINGCHANGE`, so terminals opened afterwards find `markaround`.

Windows 10 and later do not let an app make itself the default handler; it
registers as a candidate and the user chooses it under Open with. The
installer writes the keys of
[`windows/markaround-md.reg`](windows/markaround-md.reg) under
`HKEY_CURRENT_USER`: a ProgID `MarkAround.Markdown` with the app's icon and an
open command that passes `"%1"`, listed under `.md` and `.markdown`
`OpenWithProgids`. That `.reg` file writes the same keys by hand, for a
development build.

**Why NSIS and not an `.msi`.** NSIS is zlib-licensed (its stub ships inside
the installer), is on GitHub's Windows runners or one `choco install` away,
installs per user without elevation, and its script writes the registry keys
directly.
The WiX Toolset that cargo-wix drives is MS-RL, and from WiX v6 its use
requires accepting the Open Source Maintenance Fee terms; cargo-bundle's
WiX-free `.msi` writer has no Registry table, so it cannot register the
file types. An `.msi` for managed (Group Policy, Intune) deployment can be
added later beside the `.exe`.

### The Microsoft Store package

MarkAround is live on the [Microsoft Store](https://apps.microsoft.com/detail/9PGJRJB4SJKF)
(and via `winget install 9PGJRJB4SJKF`). Partner Center product identity:

| Field | Value |
|---|---|
| Store ID | `9PGJRJB4SJKF` |
| Package Family Name (PFN) | `Pezzasoft.mark-around_a01by14s40nkw` |
| Identity Name | `Pezzasoft.mark-around` |
| Publisher | `CN=02DE2F2B-A8D4-4A30-9F98-2AC43C3F1ED3` |
| PublisherDisplayName | `Pezzasoft` |
| Store URL | `https://apps.microsoft.com/detail/9PGJRJB4SJKF` |
| Deep link | `ms-windows-store://pdp/?productid=9PGJRJB4SJKF` |

`scripts/package-msix.ps1` (needs the Rust MSVC toolchain and the Windows
SDK's `makeappx.exe`) packs the same two executables with
[`windows/msix/AppxManifest.xml`](windows/msix/AppxManifest.xml) and the
tile images in `windows/msix/Assets` (generated from `assets/icon.svg` by
`scripts/make-icons`, like the icons) into
`dist\MarkAround-<version>-windows-x64.msix`. The release workflow uploads it
as the `windows-store` artifact, never to a GitHub Release.

It is unsigned and needs no signing certificate: the Store signs what you
submit, so users get a trusted publisher without a certificate or SmartScreen
warning. The manifest's `Identity` Name and Publisher and the
`PublisherDisplayName` are the product identity from Partner Center (Product
management > Product identity), and `Properties\DisplayName` is a name
reserved there (`mark-around`); the Store rejects a package whose values
differ.

What the package changes from the installer: a package cannot edit `PATH` or
write registry keys, so `markaround` reaches `PATH` through an app execution
alias on the editor's `Application` that runs `markaround.exe` (the Store
refuses a second, hidden `Application`), and `.md` and `.markdown` use a file
type association in the manifest instead of `markaround-md.reg`. Windows
still lets the user choose the default app.

The package version is the `Cargo.toml` version as `major.minor.patch.0`; the
Store reserves the last number. The Store accepted `0.1.0.0`, so `Cargo.toml`
versions map directly; `MSIX_VERSION` and the workflow's `msix_version` input
remain available as an override if needed (every Store submission must keep a
strictly higher version than the last).

#### Automated Store submission

The [Microsoft Store workflow](../.github/workflows/microsoft-store.yml) runs
when a non-prerelease GitHub Release is published (or by hand via
`workflow_dispatch`). It resolves the tag on `ubuntu-latest`, reuses the
`windows-store` `.msix` artifact built by the tag's `release` workflow
(falling back to building on `windows-latest` only if the artifact expired or
`msix_version` was overridden), then authenticates with Microsoft's `msstore`
CLI on `windows-latest` and submits the package for certification. If the four
`MSSTORE_*` secrets below are not configured yet, release-triggered runs skip
cleanly with a warning and you can upload the `windows-store` artifact by hand
in Partner Center (the product's Submission > Packages).

To enable automated submissions once:

1. In Partner Center (**Account settings > Tenants**), associate or create a
   Microsoft Entra ID tenant, then sign back into Partner Center with that
   Entra admin account.
2. In the Microsoft Entra admin center (**App registrations**), register an
   app and create a client secret (note the **Tenant ID**, **Client ID**, and
   **Client Secret**).
3. In Partner Center (**Account settings > User management > Microsoft Entra
   applications**), add that app with the **Manager** role, and copy your
   **Seller ID** from **Account settings > Legal info / Organization profile**.
4. Add `MSSTORE_TENANT_ID`, `MSSTORE_SELLER_ID`, `MSSTORE_CLIENT_ID`, and
   `MSSTORE_CLIENT_SECRET` as GitHub repository secrets.

## Signing and the secrets

Each script signs with what is configured and says so, as a warning in
GitHub Actions, when it falls back. Real certificates need only these
repository secrets (Settings > Secrets and variables > Actions); no code
changes.

| Secret | What it holds |
|---|---|
| `MACOS_CERT_P12` | A **Developer ID Application** certificate with its private key, exported from Keychain Access as `.p12`, base64-encoded: `base64 -i cert.p12 \| pbcopy` |
| `MACOS_CERT_PASSWORD` | The `.p12` export password |
| `MACOS_SIGN_IDENTITY` | Optional: the identity to use if the `.p12` holds several, e.g. `Developer ID Application: Name (TEAMID)` |
| `APPLE_ID` | The Apple ID of the developer account, for notarization |
| `APPLE_TEAM_ID` | Its 10-character Team ID |
| `APPLE_APP_PASSWORD` | An app-specific password for that Apple ID (account.apple.com > Sign-In and Security) |
| `WINDOWS_CERT_PFX` | An Authenticode code-signing certificate with its private key, `.pfx`, base64-encoded: `[Convert]::ToBase64String([IO.File]::ReadAllBytes('cert.pfx'))` |
| `WINDOWS_CERT_PASSWORD` | The `.pfx` password |
| `WINDOWS_TIMESTAMP_URL` | Optional: the CA's RFC 3161 timestamp server (default `http://timestamp.digicert.com`) |
| `HOMEBREW_TAP_TOKEN` | Fine-grained PAT with Contents (Read and write) on `pezzasoft/homebrew-tap`, used by `.github/workflows/homebrew.yml` to update `Casks/markaround.rb` on release |
| `MSSTORE_TENANT_ID` | Microsoft Entra ID Tenant ID linked to Partner Center, used by `.github/workflows/microsoft-store.yml` |
| `MSSTORE_SELLER_ID` | Partner Center Seller ID for `msstore reconfigure` |
| `MSSTORE_CLIENT_ID` | Application (client) ID of the Entra app registered with the Manager role in Partner Center |
| `MSSTORE_CLIENT_SECRET` | Client secret for that Entra app |

How each platform degrades:

- **macOS, no `MACOS_CERT_P12`:** ad-hoc signature, no notarization.
  Locally, `MACOS_SIGN_IDENTITY` alone names an identity already in the
  login keychain.
- **macOS, a Developer ID but no Apple credentials:** signed with the
  hardened runtime, not notarized; Gatekeeper still warns on first launch.
- **Windows, no `WINDOWS_CERT_PFX`:** each run makes a self-signed
  certificate, `CN=MarkAround Development (untrusted self-signed)`, signs
  with it, and deletes it from the certificate store. This exercises the
  signing path; to Windows the publisher is unknown, as if unsigned, and
  SmartScreen warns.

Code-signing certificates issued since June 2023 keep their keys in
hardware (a token or a cloud HSM), so a new one may not export as a `.pfx`.
Then `windows/sign.ps1` is the one file to change: point `signtool` at the
token or at the signing service (for example Azure Trusted Signing's
`/dlib`).

## The command-line tool

`markaround` (`crates/markaround-cli`) is a small console binary, about
0.5 MB in the `dist` profile on Linux x86-64, against the app's 100 MB
budget (`scripts/budget-size`, which measures the app only). It finds the
app next to itself, so `open` can start it.

- **macOS:** inside the bundle, `Contents/MacOS/markaround`. The app menu's
  *Install Command-Line Tool…* links it into `/usr/local/bin` when the user
  may write there, else into `~/.local/bin` (created), and says which, and
  how to add that folder to `PATH` when it is not there. A link, so it
  always runs the installed app's own version.
- **Windows:** `markaround.exe` beside the app — placed on `PATH` through an
  app execution alias in the Microsoft Store package, or added to the user's
  `PATH` by the `.exe` installer (above).
- **Linux:** see below.

`markaround skill install` then writes the bundled Agent Skill where the
user's coding harnesses look for it.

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
directly from the embedded SVG. For the command-line tool, put it beside
the app:

```sh
cargo build --release -p markaround-app -p markaround-cli
install -m 755 target/release/markaround-app target/release/markaround ~/.local/bin/
```

## One process per launch

A second launch of the app, from a file manager, the OS or the command line,
hands its paths to the running app over the Agent socket and exits, on
every platform (PRD 4.9, `crates/markaround-app/src/agents.rs`).
