<img src="assets/icon.svg" width="64" height="64" alt="MarkAround icon">

# MarkAround

**A fast native Markdown editor built in Rust on GPUI.**

Double-click a `.md` file and edit the rendered Document directly: raw Markdown syntax appears only where your cursor is, tables edit like a spreadsheet grid, and **Untouched Text is saved byte for byte**. Plain `.md` files on disk — no Electron, no vault lock-in, no account, no cloud.

> **Release:** `v0.1.8` is available on the [Microsoft Store](https://apps.microsoft.com/detail/9PGJRJB4SJKF), [GitHub Releases](https://github.com/mlperrott/mark-around/releases/latest), and [markaround.app](https://markaround.app/) for **macOS** (Apple Silicon & Intel, signed and notarized) and **Windows** (x64, Microsoft Store & direct installer); **Linux** builds and runs from source.

## Install

### macOS (Homebrew — recommended)

```sh
brew install --cask pezzasoft/tap/markaround
```

Installs the signed, notarized universal `MarkAround.app` (Apple Silicon & Intel, macOS 11+) and puts the `markaround` Agent CLI on your `PATH`.

### macOS (Direct download)

Download `MarkAround-<version>-macos-universal.dmg` from [GitHub Releases](https://github.com/mlperrott/mark-around/releases/latest) and drag **MarkAround** into `/Applications`. Choose **Install Command-Line Tool…** from the app menu to link `markaround` onto your `PATH`.

### Windows (Microsoft Store — recommended)

Install from the [Microsoft Store](https://apps.microsoft.com/detail/9PGJRJB4SJKF) or with WinGet:

```powershell
winget install 9PGJRJB4SJKF
```

Installs the Microsoft-signed Windows (x64) package with automatic updates, registers `.md` and `.markdown` files, and puts the `markaround` Agent CLI on your `PATH`.

### Windows (Direct download)

Download `MarkAround-<version>-windows-x64-installer.exe` from [GitHub Releases](https://github.com/mlperrott/mark-around/releases/latest). The installer is per-user (no administrator prompt) and adds `markaround` to your user `PATH`.

> **Windows SmartScreen notice:** The direct `v0.1.8` `.exe` installer is signed with a temporary self-signed development certificate, so Windows Defender SmartScreen will warn that the publisher is unknown. Install from the [Microsoft Store](https://apps.microsoft.com/detail/9PGJRJB4SJKF) to avoid SmartScreen, or choose **More info → Run anyway** and verify the download against `SHA256SUMS.txt` on the release page.

### Linux

Linux builds and runs from source — see [Building from source](#building-from-source) and [packaging/README.md](packaging/README.md#linux-development-only-not-a-release-target).

## Features

- **Live Preview, Source Mode & Reading Mode** — Edit in a rendered view where inline delimiters (`**bold**`, `*italic*`, `` `code` ``, `[links](url)`) and block prefixes reveal only at the cursor or selection. Fenced code blocks show a language badge and a hover **Copy** button in place of their fences, a code block too wide for the text column scrolls sideways (following the caret as you type) or, with its **Wrap** button, wraps, and their code is syntax-highlighted in every View Mode (tree-sitter, with 27 compiled-in languages: Bash, C, C++, C#, CSS, Diff, Dockerfile, Go, HTML, Java, JavaScript/JSX, JSON, Kotlin, Lua, Make, Mermaid, PHP, Python, Ruby, Rust, SQL, Swift, TOML, TSX, TypeScript, XML and YAML; common aliases such as `rs`, `py`, `sh` and `yml` work too). Switch to raw Source Mode (`Cmd/Ctrl+E`) or read-only Reading Mode at any time. Lists and quotes continue as you type: `Enter` carries the bullet, next number, task box or `>` to the new line and ends the list on an empty item, and `Tab`/`Shift+Tab` indent and outdent list items.
- **Mermaid Diagrams ([ADR-0005](docs/adr/0005-native-mermaid-rendering-with-merman.md))** — A ```` ```mermaid ```` block draws as a picture in Live Preview and Reading Mode, in the colours of the light or dark Appearance, with no browser and no network. Put the caret in it and its source shows with the Diagram under it, redrawn as you type; a source that cannot be drawn shows with the reason. A wide Diagram shrinks only so far that its labels stay readable, then scrolls sideways, and **Open Diagram** shows one in a dialog to zoom and pan, sharp at any zoom. Insert > Diagram starts one from a working example, and a Diagram copies as source, PNG or SVG. Every Mermaid diagram type is supported, except the ELK layout, which falls back to the default one.
- **GitHub-compatible Dialect** — Supports CommonMark and GFM (tables, task lists, strikethrough, autolinks), plus GitHub alerts (`> [!NOTE]`, also from the Home tab's Alert menu), footnotes (drawn as raised numbers, and followed from reference to footnote and back as links are), and math (`$...$`, `$$...$$`), drawn as KaTeX draws it, with no browser ([ADR-0006](docs/adr/0006-native-math-with-ratex-and-katex-fonts.md)); put the caret in a formula and its source shows. YAML or TOML front matter at the top of a file (as in SKILL.md, Jekyll, Astro and Obsidian files) shows as a dimmed, highlighted block with a `YAML` or `TOML` badge and stays out of the Outline. Anything outside the Dialect is preserved as literal text and never rewritten.
- **Lossless save ([ADR-0002](docs/adr/0002-lossless-save-policy.md))** — The file's bytes are the Document; MarkAround edits text in place and never re-serializes from a syntax tree. Line endings, BOM, trailing whitespace, and final newlines stay intact so Git diffs contain only what you changed. Saving is explicit (`Cmd/Ctrl+S`), backed by a crash-recovery journal (the next launch reopens unsaved work, never-saved Documents included) and a non-modal *Reload / Keep mine* banner when files change on disk.
- **Word-like table editor** — GFM pipe tables render as an interactive grid with `Tab`/`Shift+Tab` cell navigation, row and column grips, reordering, rectangular multi-cell selection, TSV/CSV spreadsheet paste, and a contextual **Table Tools** Ribbon tab. Long cells wrap to the text column, `<br>` shows as a line break, and a table too wide to wrap scrolls sideways on its own. A Cell Edit rewrites only its row; a Structural Table Edit formats the table cleanly and asks before dropping Overflow Cells.
- **Compare, Open Recent & Settings** — *Compare* shows line by line how a file changed on disk differs from your unsaved text, before you choose *Reload* or *Keep mine*. The File menu's **Open Recent** lists the files and Folders opened last, and **Settings** (`Cmd/Ctrl+,`) opens the settings file, which applies as soon as you save it.
- **Light and dark Appearance** — Follows the system's light or dark appearance live, or stays Light or Dark as picked from the View tab, the View menu or the Command Palette.
- **Keyboard-first Ribbon & navigation** — Home, Insert, View, and contextual Table Tools tabs in **Compact** (default), **Classic**, **Collapsed**, or **Hidden** display modes, with KeyTips, and a right-click menu (`Shift+F10`) of the commands for the link, table cell, code block or Diagram under the pointer. Includes tabs (files opened from Finder, Explorer or the command line join the window used last, and a new launch opens where you left off), split Panes, a live-watched Folder tree, collapsible Outline panel, Open File (`Cmd/Ctrl+O`), Open Folder (`Cmd/Ctrl+Shift+O`), Quick Switcher (`Cmd/Ctrl+P`), Command Palette (`Cmd/Ctrl+Shift+P`), and full-text Folder search (`Cmd/Ctrl+Shift+F`).
- **Find and Replace** — A Find Bar in each Pane (`Cmd/Ctrl+F`; Replace with `Cmd+Alt+F` on macOS, `Ctrl+H` on Windows and Linux) searches the raw Markdown in every View Mode, with Match Case, Whole Word and Regular Expression toggles (`Cmd+Alt+C/W/R` on macOS, `Alt+C/W/R` elsewhere), a live "3 of 17" count, `Enter`/`Shift+Enter` or `Cmd/Ctrl+G`/`Cmd/Ctrl+Shift+G` for the next and previous match, and `$1`/`${name}` replacements. Replace All is one undo step, leaves every other byte untouched, and edits table cells as Cell Edits.
- **Rich paste & privacy-respecting images** — Pastes HTML from browsers or editors as clean Markdown (`Cmd/Ctrl+Shift+V` for plain text), renders local images, saves dropped and pasted images (screenshots too) as attachments, and blocks remote images by default until you allow them (once, per file, per Folder, or always).
- **Agent CLI (`markaround`)** — A lightweight companion CLI that lets coding agents (Claude Code, Codex, Gemini CLI, Cursor, and others) work directly with your open Documents ([ADR-0004](docs/adr/0004-agents-through-a-cli-into-the-live-document.md)).

## Agent CLI (`markaround`)

`markaround` talks to the running app over a per-user local socket (named pipe on Windows, never a TCP port). Agent Edits apply live to the open Document buffer as a single undo step, highlight briefly where they land, and never write to disk unless saved.

```sh
# Open MarkAround (or bring it to the front)
markaround

# See open Documents and which one is active
markaround list

# Open a file or Folder in the running app (launches MarkAround if needed)
markaround open README.md

# Read the active Document's current buffer, unsaved edits included
markaround read active

# Apply an exact-text replacement live in the window
markaround edit active --old "teh" --new "the"

# Inspect the caret and current selection
markaround selection

# Save losslessly (never opens a dialog; fails cleanly if Untitled/read-only/changed on disk)
markaround save active
```

Every command supports `--json`, and `edit --stdin` accepts a batch of atomic JSON replacements. To teach your coding agent how to use it, install the bundled Agent Skill:

```sh
markaround skill install
```

On macOS, Homebrew links `markaround` onto your `PATH` automatically; if you installed from the `.dmg`, choose **Install Command-Line Tool…** from the app menu. On Windows, both the Microsoft Store package (via an app execution alias) and the `.exe` installer put it on your `PATH` automatically.

## Building from source

### Prerequisites

- [Rust](https://rustup.rs/): rustup installs the version in `rust-toolchain.toml`.
- **Linux (Debian/Ubuntu):** install the system libraries GPUI requires:
  ```sh
  ./scripts/setup-linux-dev.sh
  ```

### Build and run

```sh
# Run the editor
cargo run --release -p markaround-app

# Build both the editor and the `markaround` CLI
cargo build --release -p markaround-app -p markaround-cli
```

### Checks and tests

Run the same checks CI runs (formatting, Clippy with `-D warnings`, workspace tests, licence checks, and `cargo-deny`):

```sh
./scripts/check
# Or without cargo-deny installed:
./scripts/check --no-deny
```

The PRD's binary-size and idle-memory budgets have their own gates, run in CI on a shipped (`dist`) build: `scripts/budget-size` and `scripts/budget-memory` (Linux, under Xvfb). The memory baseline is the CI runner's, so a local `scripts/budget-memory` only warns when out of bounds; set `CI=1` to make it fail.

### Packaging and installers

See [packaging/README.md](packaging/README.md) for building the macOS Universal `.dmg`, Homebrew Cask tap, Windows NSIS `.exe` installer, Microsoft Store `.msix`, and local Linux `.desktop` setup. Pre-built installers are published on [GitHub Releases](https://github.com/mlperrott/mark-around/releases/latest).

## Architecture

MarkAround separates its core editor crates from the UI shell ([ADR-0001](docs/adr/0001-gpui-kit-shell-custom-canvas.md)): only `markaround-app` depends on GPUI and `gpui-kit`, and its Document canvas uses core GPUI APIs only. Document structure comes from `pulldown-cmark` ([ADR-0003](docs/adr/0003-pulldown-cmark-for-structure.md)); `tree-sitter` only highlights the code in fenced code blocks.

| Crate | Responsibility | GPUI |
| --- | --- | --- |
| `markaround-text` | Rope buffer (`ropey`), edits, undo, crash-recovery journal, line endings & BOM | No |
| `markaround-syntax` | `pulldown-cmark` Dialect parser wrapper and incremental block index | No |
| `markaround-highlight` | Fenced code blocks' syntax highlighting: `tree-sitter` and its compiled-in grammars, each built on first use | No |
| `markaround-mermaid` | Diagrams: Mermaid source to SVG and pixels (`merman`, `resvg`), with a deadline and crash containment | No |
| `markaround-math` | Math: TeX to pixels, laid out by `ratex` in KaTeX's fonts, with a deadline and crash containment | No |
| `markaround-table` | GFM table grid model, Cell Edit and Structural Table Edit serialization | No |
| `markaround-search` | Fuzzy matching (`nucleo`), Folder file index, full-text search, and in-Document find and replacement expansion | No |
| `markaround-html` | HTML-to-Markdown clipboard paste conversion | No |
| `markaround-ipc` | Per-user socket / named-pipe transport and JSON-lines protocol | No |
| `markaround-cli` | The `markaround` command-line tool and bundled Agent Skill | No |
| `markaround-app` | Application shell (`gpui-kit`), Ribbon, and custom GPUI canvas | Yes |
| `markaround-icons` | Build-time tool that generates platform icons from `assets/icon.svg` (not shipped) | No |

### Documentation

- [docs/PRD.md](docs/PRD.md) — Product requirements and roadmap
- [GLOSSARY.md](GLOSSARY.md) — Project vocabulary
- [CODING_STANDARDS.md](CODING_STANDARDS.md) — Engineering and review standards
- [docs/adr/](docs/adr/) — Architecture Decision Records
- [packaging/README.md](packaging/README.md) — Packaging, signing, icons, and third-party licences

## Contributing

Contributions are welcome! See [CONTRIBUTING.md](CONTRIBUTING.md); report security problems privately as [SECURITY.md](SECURITY.md) describes. Before opening a pull request:

1. Read [GLOSSARY.md](GLOSSARY.md), [CODING_STANDARDS.md](CODING_STANDARDS.md), and the [ADRs](docs/adr/) — in particular the lossless-save policy ([ADR-0002](docs/adr/0002-lossless-save-policy.md)) and crate boundaries ([ADR-0001](docs/adr/0001-gpui-kit-shell-custom-canvas.md)).
2. Keep dependencies permissive or MPL-2.0 only (no GPL or AGPL; enforced via [deny.toml](deny.toml); the one exception is the KaTeX fonts, [ADR-0006](docs/adr/0006-native-math-with-ratex-and-katex-fonts.md)). If `Cargo.lock` changes, regenerate the committed third-party licence list with `scripts/make-licenses`.
3. Run `./scripts/check` and ensure everything passes.

## License

Copyright 2026 Mark Perrott. Licensed under the [Apache License, Version 2.0](LICENSE).
Redistributions must carry the attribution notices in [NOTICE](NOTICE), as section 4(d) of the licence describes.

Created in [T3 Code](https://t3.codes).
